//! Spawn → park → resume against the fake host, a temporary home, a temporary git repo, and sleeper processes standing
//! in for `claude` and for long jobs.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::jobs::{Registration, register};
use headwork::ops::launch::{
    OrchestratorOrigin, OrchestratorStart, StartMode, claude_command, first_prompt,
    orchestrator_prompt,
};
use headwork::ops::park::{OrchestratorEnd, ParkOptions, RecapSource, park};
use headwork::ops::recap::{mechanical, orchestrator_mechanical};
use headwork::ops::resume::{ResumeOptions, TaskOutcome, last_mode, resume, would_close};
use headwork::ops::spawn::{SpawnRequest, pump, spawn};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::{SurfaceState, TerminalHost};
use headwork_adapters::proc::is_alive;
use headwork_core::config::ParkPolicy;
use headwork_core::lifecycle::SessionFacts;
use headwork_core::{
    Actor, AskKind, Config, JobState, MachineMode, Model, PermissionMode, ProjectName, RecapKind,
    Role, SessionState, Slug, TaskRequest, TaskShape, TaskState, Trigger,
};
use headwork_store::{
    EVENT_TOOL, EventFilter, NewAsk, NewRecap, NewSession, NewTask, PrSeen, Store, Task,
};

const EXE: &str = "S:/bin/headwork.exe";
const SLEEPER_ROLE: &str = "HEADWORK_PARK_ROLE";

struct World {
    dir: tempfile::TempDir,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    children: Vec<Child>,
}

impl Drop for World {
    fn drop(&mut self) {
        for child in &mut self.children {
            drop(child.kill());
            drop(child.wait());
        }
    }
}

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

fn world() -> World {
    world_with("")
}

fn world_with(extra: &str) -> World {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("demo");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "master"]);
    git_in(&main, &["config", "user.name", "t"]);
    git_in(&main, &["config", "user.email", "t@t"]);
    std::fs::write(main.join("tracked.txt"), "one\n").unwrap();
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-q", "-m", "init"]);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\nhost = \"wmux\"\n\n[project.demo]\nmain = \"{main_text}\"\n\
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
            base: None,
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
            allow_ask: &[],
            epic: None,
        };
        let env = env!(self);
        let task = spawn(&mut self.store, &env, &request).unwrap().0;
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
        pump(
            &mut self.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
        )
        .unwrap();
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
        keep_orchestrator: false,
    }
}

const fn keeping(deadline_ms: u64) -> ParkOptions {
    ParkOptions {
        keep_orchestrator: true,
        ..quick(deadline_ms)
    }
}

fn orchestrator_panes(w: &World) -> usize {
    panes_of(w)
        .iter()
        .filter(|c| c.contains(" orchestrator "))
        .count()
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
        spawn(
            &mut w.store,
            &env,
            &SpawnRequest {
                holds: headwork_core::backlog::TaskHolds::default(),
                base: None,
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
                allow_ask: &[],
                epic: None,
            },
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
    let resumed = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
fn a_crash_resumes_by_hand_but_waits_for_the_root_at_logon() {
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
    let claude_dir = claude_dir_with(&w, &[&session]);
    let env = env!(w);
    let logon = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir.clone(),
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &logon,
    )
    .unwrap();
    assert!(
        matches!(report.tasks[0].outcome, TaskOutcome::Skipped { .. }),
        "{report:?}"
    );
    assert_eq!(
        w.state(&sand),
        TaskState::Interrupted,
        "left for the orchestrator to ask"
    );
    let by_hand = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &by_hand,
    )
    .unwrap();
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

fn fresh_orchestrator(line: &str, old: &str) -> String {
    assert!(
        !line.contains("--resume"),
        "never continues the old conversation: {line}"
    );
    let id = line
        .split("--session ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap()
        .to_owned();
    assert_ne!(id, old, "a new session: {line}");
    id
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
        resume(
            &mut w.store,
            &env,
            &headwork_adapters::git::FakeGit::new(),
            &opts
        )
        .is_err(),
        "a park is running"
    );
}

impl World {
    /// A running orchestrator session in the user's own pane, as `headwork orchestrator` records it.
    fn orchestrator(&mut self) -> (String, u32, PathBuf) {
        let pid = self.sleeper();
        let (id, dir) = self.orchestrator_as(pid);
        (id, pid, dir)
    }

    /// An orchestrator session whose launcher and `claude` are recorded as `pid`.
    fn orchestrator_as(&mut self, pid: u32) -> (String, PathBuf) {
        let id = format!("orchestrator-{}-{pid}", self.children.len());
        self.store
            .record_session(
                &NewSession {
                    id: id.clone(),
                    task_id: None,
                    role: Role::Orchestrator,
                    rc_name: "orchestrator".to_owned(),
                    host: "wmux".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        self.store.session_launched(&id, pid, pid, "job").unwrap();
        let dir = self.dir.path().join("code");
        std::fs::create_dir_all(&dir).unwrap();
        self.store
            .set_session_dir(&id, &dir.display().to_string().replace('\\', "/"))
            .unwrap();
        (id, dir)
    }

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
    /// The orchestrator in `surface` was asked to exit twice after every worker's pane closed, then its processes
    /// ended, its pane closed and its session recorded over.
    fn assert_closed_last(&self, surface: &str, orchestrator: &str, pid: u32) {
        let calls = self.host.calls();
        let exit = calls
            .iter()
            .position(|c| c == &format!("send {surface} /exit"));
        let worker_closed = calls
            .iter()
            .rposition(|c| c.starts_with("close-") && c.split(' ').nth(1) != Some(surface));
        assert!(
            exit.is_some() && worker_closed.is_some() && exit > worker_closed,
            "/exit is typed into its pane after the workers' panes close: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c == &format!("send-key {surface} Escape")),
            "the second ask interrupts: {calls:?}"
        );
        assert!(
            calls.contains(&format!("close-surface {surface}")),
            "its pane is closed: {calls:?}"
        );
        assert_eq!(
            self.session_events_of(orchestrator, "exit-asked"),
            3,
            "the own ladder: /exit, then after Escape, then Ctrl+C twice"
        );
        assert_eq!(self.events_of("orchestrator-closed"), 1, "logged");
        assert!(dead(pid), "the park ends the orchestrator");
        assert_eq!(
            self.store.session(orchestrator).unwrap().unwrap().0.state,
            SessionState::Ended,
            "its session is over"
        );
    }
}

#[test]
fn park_asks_the_root_for_a_recap_closes_it_last_and_resume_brings_exactly_one_back() {
    let mut w = world();
    let (sand, sand_session, _) = w.working("sand");
    let (orchestrator, root_pid, root_dir) = w.orchestrator();
    let surface = w.seen_in("Workspace 1", &orchestrator);
    let record = w.store.begin_park(60, Actor::User).unwrap();
    w.store
        .add_recap(
            &NewRecap {
                task_id: None,
                session_id: Some(&orchestrator),
                kind: RecapKind::Session,
                body: "coordinating sand; the user waits on nothing",
            },
            Actor::Orchestrator,
        )
        .unwrap();
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(400)).unwrap();
    assert_eq!(report.park, record.id, "the park carries on");
    let parked_root = report.orchestrator.clone().unwrap();
    assert_eq!(
        parked_root.session, orchestrator,
        "the orchestrator is recorded"
    );
    assert_eq!(parked_root.recap, RecapSource::Session, "{report:?}");
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("send {surface} ")) && c.contains("recap")),
        "the orchestrator is asked for a recap: {:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("orchestrator-asked"), 1, "the ask is logged");
    assert_eq!(
        parked_root.end,
        OrchestratorEnd::Ended,
        "the fake pane ignores /exit, so its processes are ended: {report:?}"
    );
    w.assert_closed_last(&surface, &orchestrator, root_pid);
    assert_eq!(w.state(&sand), TaskState::Parked, "the worker is parked");
    assert!(report.safe_to_restart, "{report:?}");
    let restored = w.seen_in("Workspace 1", &orchestrator);
    let claude_dir = claude_dir_with(&w, &[&sand_session, &orchestrator]);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        matches!(report.orchestrator, Some(TaskOutcome::Fresh { .. })),
        "{report:?}"
    );
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    let fresh = fresh_orchestrator(&line, &orchestrator);
    assert_eq!(orchestrator_panes(&w), 1, "exactly one orchestrator opens");
    assert!(
        w.host
            .calls()
            .contains(&format!("close-surface {restored}")),
        "the pane the host restored for the orchestrator is closed: {:?}",
        w.host.calls()
    );
    let placed = w.store.session(&fresh).unwrap().unwrap().0;
    assert!(placed.host_surface.is_some(), "the new pane is recorded");
    assert_eq!(
        w.store.session_dir(&fresh).unwrap().unwrap(),
        root_dir.display().to_string().replace('\\', "/"),
        "same folder"
    );
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("## Orchestrator"), "{summary}");
    assert!(summary.contains("coordinating sand"), "{summary}");
}

#[test]
fn an_orchestrator_whose_transcript_is_gone_starts_fresh_and_a_running_one_is_left_alone() {
    let mut w = world();
    let (orchestrator, root_pid, _) = w.orchestrator();
    let env = env!(w);
    let report = park(&mut w.store, &env, keeping(200)).unwrap();
    let parked_root = report.orchestrator.clone().unwrap();
    assert_eq!(parked_root.end, OrchestratorEnd::Kept, "{report:?}");
    assert!(
        is_alive(root_pid).unwrap(),
        "--keep-orchestrator leaves it running"
    );
    assert_eq!(w.events_of("orchestrator-kept"), 1, "logged");
    assert_eq!(w.events_of("exit-asked"), 0, "not asked to exit");
    assert_eq!(parked_root.recap, RecapSource::Mechanical, "{report:?}");
    assert!(parked_root.problem.is_some(), "its pane is unknown");
    assert_eq!(
        w.events_of("orchestrator-unasked"),
        1,
        "why it was not asked is logged"
    );
    let mechanical = w
        .store
        .latest_session_recap(&orchestrator)
        .unwrap()
        .unwrap();
    assert!(
        mechanical.body.contains("its pane is unknown"),
        "the mechanical recap says why: {}",
        mechanical.body
    );

    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        matches!(&report.orchestrator, Some(TaskOutcome::Skipped { reason }) if reason.contains("still runs")),
        "the orchestrator never stopped: {report:?}"
    );

    assert!(headwork_adapters::proc::kill_tree(root_pid).unwrap());
    assert!(dead(root_pid), "a crash ends the orchestrator");
    let logon = ResumeOptions {
        logon: true,
        ..opts
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &logon,
    )
    .unwrap();
    assert!(
        matches!(report.orchestrator, Some(TaskOutcome::Fresh { .. })),
        "a crashed orchestrator comes back at logon: {report:?}"
    );
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    assert!(!line.contains("--resume"), "{line}");
    assert!(!line.contains(&orchestrator), "a new session: {line}");
    assert_eq!(orchestrator_panes(&w), 1, "exactly one orchestrator opens");
}

impl World {
    /// The orchestrator's prompt hook firing: the start of one of its turns.
    fn prompted(&self, session: &str) {
        self.store
            .append_event(
                Actor::Hook,
                None,
                Some(session),
                "prompt",
                &serde_json::json!({ "cross_session": false, "from": null }),
            )
            .unwrap();
    }

    fn orchestrator_recap(&mut self, session: &str, body: &str) {
        self.store
            .add_recap(
                &NewRecap {
                    task_id: None,
                    session_id: Some(session),
                    kind: RecapKind::Session,
                    body,
                },
                Actor::Orchestrator,
            )
            .unwrap();
    }
}

#[test]
fn park_takes_the_recap_the_orchestrator_wrote_in_the_turn_that_started_it() {
    let mut w = world();
    let (orchestrator, _, _) = w.orchestrator();
    let surface = w.seen_in("Workspace 1", &orchestrator);
    w.prompted(&orchestrator);
    w.orchestrator_recap(&orchestrator, "coordinating sand before the restart");
    let env = env!(w);
    let started = Instant::now();
    let report = park(&mut w.store, &env, keeping(5_000)).unwrap();
    let parked = report.orchestrator.clone().unwrap();
    assert_eq!(parked.recap, RecapSource::Session, "{report:?}");
    assert_eq!(parked.problem, None, "{report:?}");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the park does not wait for a recap it already has"
    );
    assert!(
        !w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("send {surface} "))),
        "the orchestrator is not asked again: {:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("recap-adopted"), 1, "logged");
    let recap = w
        .store
        .orchestrator_park_recap(report.park, &orchestrator)
        .unwrap()
        .unwrap();
    assert_eq!(recap.kind, RecapKind::Session, "its own recap");
    assert_eq!(
        recap.body, "coordinating sand before the restart",
        "its own words"
    );
}

#[test]
fn a_recap_from_before_the_orchestrators_latest_turn_does_not_count_and_it_is_asked() {
    let mut w = world();
    let (orchestrator, _, _) = w.orchestrator();
    let surface = w.seen_in("Workspace 1", &orchestrator);
    w.orchestrator_recap(&orchestrator, "an old recap");
    std::thread::sleep(Duration::from_millis(20));
    w.prompted(&orchestrator);
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(300)).unwrap();
    let parked = report.orchestrator.clone().unwrap();
    assert_eq!(
        parked.recap,
        RecapSource::Mechanical,
        "it never answered: {report:?}"
    );
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("send {surface} ")) && c.contains("recap")),
        "the orchestrator is asked for a recap: {:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("recap-adopted"), 0, "nothing adopted");
    assert_eq!(w.events_of("orchestrator-asked"), 1, "the ask is logged");
}

impl World {
    /// An orchestrator session the store recorded and saw end, whose conversation the host runs again outside headwork
    /// in the surface returned, as wmux does after a reboot with a plain `claude --resume <id>`.
    fn unmanaged_orchestrator(&mut self) -> (String, String) {
        let (id, pid, _) = self.orchestrator();
        assert!(
            headwork_adapters::proc::kill_tree(pid).unwrap(),
            "the sleeper is ended"
        );
        assert!(dead(pid), "the managed process is gone");
        self.store
            .set_session_state(&id, SessionState::Ended, Actor::Hook)
            .unwrap();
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

#[test]
fn park_records_an_orchestrator_running_outside_headwork_and_resume_brings_it_back_under_headwork()
{
    let mut w = world();
    let (_, sand_session, _) = w.working("sand");
    let (orchestrator, surface) = w.unmanaged_orchestrator();
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    let parked = report.orchestrator.clone().unwrap();
    assert_eq!(
        parked.session, orchestrator,
        "the park records it: {report:?}"
    );
    assert_eq!(
        parked.recap,
        RecapSource::Mechanical,
        "it has no recap tool"
    );
    assert!(
        parked
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("outside headwork")),
        "{report:?}"
    );
    assert!(
        !w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("send {surface} ")) && c.contains("recap")),
        "it is not asked for a recap it cannot write: {:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("orchestrator-unmanaged"), 1, "logged");
    assert_eq!(
        parked.end,
        OrchestratorEnd::Ended,
        "its pane is closed: {report:?}"
    );
    assert!(
        w.host.calls().contains(&format!("send {surface} /exit"))
            && w.host.calls().contains(&format!("close-surface {surface}")),
        "asked to exit, then its pane closed: {:?}",
        w.host.calls()
    );
    let surface = w.seen_in("Workspace 1", &orchestrator);

    let claude_dir = claude_dir_with(&w, &[&sand_session, &orchestrator]);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: false,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    assert!(
        would_close(&w.store, &env, &surface).unwrap(),
        "a resume started in its surface must detach"
    );
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        matches!(report.orchestrator, Some(TaskOutcome::Fresh { .. })),
        "{report:?}"
    );
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    let fresh = fresh_orchestrator(&line, &orchestrator);
    assert_eq!(orchestrator_panes(&w), 1, "exactly one orchestrator opens");
    assert!(
        w.host.calls().contains(&format!("close-surface {surface}")),
        "the copy the host restored after the restart is closed: {:?}",
        w.host.calls()
    );
    assert!(
        w.store.session(&fresh).unwrap().is_some(),
        "the new session is recorded"
    );
    let summary = std::fs::read_to_string(&report.summary).unwrap();
    assert!(summary.contains("ran outside headwork"), "{summary}");
    assert!(
        summary.contains("## Tasks")
            && summary.contains("demo-sand")
            && summary.contains("## Recent log"),
        "a mechanical orchestrator recap built from the store: {summary}"
    );
}

#[test]
fn a_resume_without_a_park_brings_an_orchestrator_the_host_restored_back_under_headwork() {
    let mut w = world();
    let (orchestrator, surface) = w.unmanaged_orchestrator();
    let other = w.seen_in("Workspace 2", "someone-else");
    let claude_dir = claude_dir_with(&w, &[&orchestrator]);
    let env = env!(w);
    assert!(
        would_close(&w.store, &env, &surface).unwrap(),
        "its own surface"
    );
    assert!(
        !would_close(&w.store, &env, &other).unwrap(),
        "another surface"
    );
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        matches!(report.orchestrator, Some(TaskOutcome::Fresh { .. })),
        "{report:?}"
    );
    assert!(
        w.host.calls().contains(&format!("close-surface {surface}")),
        "{:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("orchestrator-unmanaged"), 1, "logged");
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    let fresh = fresh_orchestrator(&line, &orchestrator);
    let placed = w.store.session(&fresh).unwrap().unwrap().0;
    assert_eq!(
        placed.state,
        SessionState::Starting,
        "back under headwork: {placed:?}"
    );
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
    w.host
        .close_workspace(&headwork_adapters::host::WorkspaceId(old.clone()))
        .unwrap();
    let claude_dir = claude_dir_with(&w, &[&lead_session, &review_session, &render_session]);
    let env = env!(w);
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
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
        ["new-workspace demo-plan", "new-workspace demo-plan"],
        "only the lead makes a workspace, at spawn and at resume"
    );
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
        &headwork_adapters::git::FakeGit::new(),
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
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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

#[test]
fn an_orchestrator_comes_back_in_the_mode_its_transcript_last_records() {
    let mut w = world();
    let (orchestrator, _) = w.unmanaged_orchestrator();
    let claude_dir = claude_dir_with(&w, &[&orchestrator]);
    transcript(
        &claude_dir,
        &orchestrator,
        concat!(
            r#"{"type":"permission-mode","permissionMode":"default"}"#,
            "
",
            r#"{"type":"permission-mode","permissionMode":"auto"}"#,
            "
"
        ),
    );
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    fresh_orchestrator(&line, &orchestrator);
    assert!(line.contains("--mode auto --summary"), "{line}");
}

#[test]
fn an_orchestrator_whose_transcript_is_gone_comes_back_in_the_mode_its_hooks_reported() {
    let mut w = world();
    let (orchestrator, _) = w.unmanaged_orchestrator();
    w.store
        .set_session_mode(&orchestrator, PermissionMode::Auto, Actor::Hook)
        .unwrap();
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[]),
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        matches!(report.orchestrator, Some(TaskOutcome::Fresh { .. })),
        "{report:?}"
    );
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    assert!(line.contains("--mode auto --summary"), "{line}");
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

fn plain_task(w: &mut World, slug: &str) -> Task {
    let new = NewTask {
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
    resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
fn the_orchestrators_mechanical_recap_says_none_for_an_empty_board_and_lists_each_section() {
    let mut w = world();
    let empty = orchestrator_mechanical(&w.store, "r").unwrap();
    assert!(empty.contains("## Tasks\n\nnone\n"), "{empty}");
    assert!(
        !empty.contains("## Queue") && !empty.contains("## Asks without a task"),
        "{empty}"
    );
    assert!(
        !empty.contains("## Rules") && !empty.contains("## Registered jobs"),
        "{empty}"
    );

    let (sand, session, _) = w.working("sand");
    let queued = plain_task(&mut w, "later");
    assert_eq!(queued.state, TaskState::Queued);
    w.store
        .open_ask(
            &NewAsk {
                task_id: None,
                session_id: None,
                kind: AskKind::Question,
                question: "Which video next?".to_owned(),
                options: vec!["A".to_owned(), "B".to_owned()],
                header: None,
            },
            Actor::Orchestrator,
        )
        .unwrap();
    w.store
        .add_rule("worker", "never touch the render queue", Actor::User)
        .unwrap();
    let pid = w.sleeper();
    let env = env!(w);
    register(
        &mut w.store,
        &env,
        &sand,
        &session,
        &job("train", ParkPolicy::Rerun, pid, None),
    )
    .unwrap();
    let text = orchestrator_mechanical(&w.store, "r").unwrap();
    assert!(
        text.starts_with("# Recap of the orchestrator (r)"),
        "{text}"
    );
    assert!(text.contains("- demo-sand (task, "), "{text}");
    assert!(
        text.contains("## Queue, in start order\n\n- demo-later\n"),
        "{text}"
    );
    assert!(
        text.contains("## Asks without a task\n\n- Which video next? (options: A | B)"),
        "{text}"
    );
    assert!(
        text.contains("(still active)\n\n- [worker] never touch the render queue"),
        "{text}"
    );
    assert!(
        text.contains("## Registered jobs not over\n\n- `train` (rerun, "),
        "{text}"
    );
    assert!(text.contains("## Recent log, oldest first"), "{text}");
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
    let start = |resume: bool| OrchestratorStart {
        name: "orchestrator".to_owned(),
        agent: None,
        prompt: "NEW PROMPT".to_owned(),
        model: None,
        effort: None,
        mode: PermissionMode::Auto,
        origin: OrchestratorOrigin::Back {
            session: "s".to_owned(),
            resume,
            summary: Some("S:/summary.md".to_owned()),
        },
    };
    let fresh = orchestrator_prompt(&start(false));
    assert!(
        fresh.contains("started again after a restart as a new session so your context is fresh"),
        "{fresh}"
    );
    assert!(
        fresh.contains("Read HANDOFF.md beside CLAUDE.md."),
        "{fresh}"
    );
    assert!(fresh.contains("S:/summary.md"), "{fresh}");
    assert!(
        fresh.contains("ask it again with AskUserQuestion"),
        "{fresh}"
    );
    let resumed = orchestrator_prompt(&start(true));
    assert!(resumed.starts_with("Resumed after a restart."), "{resumed}");
    assert!(
        resumed.contains("ask it again with AskUserQuestion"),
        "{resumed}"
    );
}

#[test]
fn an_orchestrator_resume_ends_the_old_session_and_the_new_one_starts_in_its_mode() {
    let mut w = world();
    let (old, _) = w.unmanaged_orchestrator();
    w.store
        .set_session_mode(&old, PermissionMode::Plan, Actor::Hook)
        .unwrap();
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir: claude_dir_with(&w, &[&old]),
    };
    resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert_eq!(
        w.store.session(&old).unwrap().unwrap().0.state,
        SessionState::Ended
    );
    let line = panes_of(&w)
        .into_iter()
        .find(|c| c.contains(" orchestrator "))
        .unwrap();
    let new = fresh_orchestrator(&line, &old);
    let (row, task) = w.store.session(&new).unwrap().unwrap();
    assert_eq!(task, None);
    assert_eq!(row.rc_name, "orchestrator");
    assert!(line.contains("--mode plan --summary"), "{line}");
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

fn detached_argv(w: &World) -> Vec<String> {
    let events = w
        .store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap();
    let event = events.iter().find(|e| e.kind == "detached").unwrap();
    event.data["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_park_running_under_the_orchestrator_hands_its_close_to_a_detached_closer() {
    let mut w = world();
    let own = std::process::id();
    let (orchestrator, _) = w.orchestrator_as(own);
    let surface = w.seen_in("Workspace 1", &orchestrator);
    let exe = std::env::current_exe().unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: &exe,
        actor: Actor::User,
    };
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    let parked = report.orchestrator.clone().unwrap();
    assert!(
        matches!(parked.end, OrchestratorEnd::Detached { .. }),
        "a park under the orchestrator's pid cannot end it itself: {report:?}"
    );
    let home = w.home.root().display().to_string();
    assert_eq!(
        detached_argv(&w),
        [
            "park",
            "--close-orchestrator",
            orchestrator.as_str(),
            "--after",
            own.to_string().as_str(),
            "--home",
            home.as_str(),
        ],
        "the closer waits for this park, in this home"
    );
    assert!(
        !w.host.calls().contains(&format!("send {surface} /exit")),
        "the park itself types nothing: {:?}",
        w.host.calls()
    );
    assert_ne!(
        w.store.session(&orchestrator).unwrap().unwrap().0.state,
        SessionState::Ended,
        "the closer ends it later"
    );
}

#[test]
fn a_closer_that_does_not_start_is_reported_and_the_orchestrator_is_left() {
    let mut w = world();
    let (orchestrator, _) = w.orchestrator_as(std::process::id());
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(200)).unwrap();
    let parked = report.orchestrator.clone().unwrap();
    assert!(
        matches!(&parked.end, OrchestratorEnd::Failed { problem } if problem.contains("did not start")),
        "{report:?}"
    );
    assert_eq!(w.events_of("orchestrator-closed"), 1, "logged");
    assert!(
        report.safe_to_restart,
        "the restart ends it anyway: {report:?}"
    );
    assert_ne!(
        w.store.session(&orchestrator).unwrap().unwrap().0.state,
        SessionState::Ended,
        "left running"
    );
}

#[test]
fn the_closer_waits_for_the_park_to_exit_before_it_closes_the_orchestrator() {
    let mut w = world();
    let (orchestrator, root_pid, _) = w.orchestrator();
    let surface = w.seen_in("Workspace 1", &orchestrator);
    let park_pid = w.sleeper();
    let started = Instant::now();
    let killer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1_500));
        headwork_adapters::proc::kill_tree(park_pid).unwrap()
    });
    let env = env!(w);
    let end =
        headwork::ops::park::close_orchestrator_after(&mut w.store, &env, &orchestrator, park_pid)
            .unwrap();
    assert!(killer.join().unwrap(), "the park stand-in ran until killed");
    assert!(
        started.elapsed() >= Duration::from_millis(1_400),
        "nothing is closed while the park runs: {:?}",
        started.elapsed()
    );
    assert_eq!(end, OrchestratorEnd::Ended, "the fake pane ignores /exit");
    assert!(dead(root_pid), "then the orchestrator is ended");
    assert!(
        w.host.calls().contains(&format!("close-surface {surface}")),
        "and its pane closed: {:?}",
        w.host.calls()
    );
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

fn resume_restored(w: &mut World, orchestrator: &str) {
    let claude_dir = claude_dir_with(w, &[orchestrator]);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
}

#[test]
fn a_restored_pane_whose_session_leaves_on_exit_is_closed_after_one_step() {
    let mut w = world();
    let (orchestrator, surface) = w.unmanaged_orchestrator();
    w.host
        .leave_on_exit(&headwork_adapters::host::SurfaceId(surface.clone()));
    resume_restored(&mut w, &orchestrator);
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
    let (orchestrator, surface) = w.unmanaged_orchestrator();
    w.host.fail_states_once_typed();
    resume_restored(&mut w, &orchestrator);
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
    let mut draft = headwork_core::backlog::parse(&format!(
        "## demo

- [ ] For you: {text}
"
    ))
    .items
    .remove(0);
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
                ..BacklogMove::new(
                    Target::InProgress,
                    BacklogActor::Orchestrator,
                    Actor::Orchestrator,
                    true,
                )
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
    let mut draft = headwork_core::backlog::parse(&format!(
        "## demo

- [ ] {text}
"
    ))
    .items
    .remove(0);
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
    resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap()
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
fn the_park_notice_and_the_mechanical_recap_name_the_items_in_progress_and_their_tasks() {
    let mut w = world();
    let item = backlog_item(&mut w, "Buff the\nbrass", None);
    let (task, _, _) = w.working("buff");
    link_item(&mut w, item, &task);
    let prompt = headwork::ops::park::orchestrator_park_prompt(&w.store);
    assert!(
        prompt.starts_with(headwork::ops::park::ORCHESTRATOR_PARK_PROMPT),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("#{item} Buff the brass (task demo-buff")),
        "{prompt}"
    );
    assert!(!prompt.contains('\n'), "{prompt}");
    let recap = orchestrator_mechanical(&w.store, "test").unwrap();
    assert!(recap.contains("## Backlog in progress"), "{recap}");
    assert!(recap.contains("task demo-buff"), "{recap}");
    let other = world();
    assert_eq!(
        headwork::ops::park::orchestrator_park_prompt(&other.store),
        headwork::ops::park::ORCHESTRATOR_PARK_PROMPT
    );
}

#[test]
fn a_child_whose_dependency_finished_during_the_park_is_started_by_the_runner_at_resume() {
    use headwork_core::backlog::{BacklogActor, ItemKind, Target};
    use headwork_store::{BacklogMove, ItemPlan, ItemShape};
    let mut w = world_with("\n[epics]\nintegration = false\nmax_parallel = 2\n");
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
        base: None,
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
        allow_ask: &[],
        epic: None,
    };
    let env = env!(w);
    spawn(&mut w.store, &env, &request).unwrap().0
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
    git_in(&main, &["checkout", "-q", "-b", "tar-2"]);
    git_in(
        &main,
        &["commit", "-q", "--allow-empty", "-m", "in the way"],
    );
    git_in(&main, &["checkout", "-q", "master"]);
    let report = resume_report(&mut w, &[&session]);
    assert_eq!(
        w.store.backlog_respawns(item).unwrap(),
        1,
        "{:?}",
        report.backlog
    );
    let newest = w.store.backlog_item(item).unwrap().task.unwrap();
    assert_eq!(newest.state, TaskState::Failed, "{:?}", report.backlog);
    let second = resume_report(&mut w, &[]);
    assert!(second.backlog.respawned.is_empty(), "{:?}", second.backlog);
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
    assert!(
        second
            .backlog
            .blocked
            .iter()
            .any(|entry| entry.item == item
                && entry.why == headwork_core::backlog::NotRespawned::Spent),
        "{:?}",
        second.backlog
    );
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
fn a_spawn_that_fails_after_its_task_row_exists_is_undone_counted_and_listed_as_failed() {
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
    assert_eq!(w.store.backlog_respawns(item).unwrap(), 1);
    let half_made = w.store.find_task("demo/nail-2").unwrap().unwrap();
    assert_eq!(half_made.state, TaskState::Dropped);
    assert_eq!(event_data(&w, "backlog-respawned").len(), 1);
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
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(report.is_nothing_parked(), "{report:?}");
    assert_eq!(w.store.machine_mode().unwrap(), MachineMode::Normal);
    assert!(
        w.store.current_park().unwrap().is_none(),
        "no park row is made"
    );
    let again = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
    let first = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        !first.is_nothing_parked(),
        "an unresumed park is resumed: {first:?}"
    );
    assert!(first.park.is_some(), "{first:?}");
    let second = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
    let first = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        first
            .tasks
            .iter()
            .any(|t| matches!(t.outcome, TaskOutcome::Fresh { .. })),
        "the parked task comes back: {first:?}"
    );
    let second = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
    assert!(w.store.current_park().unwrap().is_none());
    let env = env!(w);
    let opts = logon_options(&w, &[&session]);
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(!report.is_nothing_parked(), "{report:?}");
    assert_eq!(report.tasks.len(), 1, "{report:?}");
}

#[test]
fn a_logon_resume_acts_on_a_crashed_orchestrator_with_no_park_and_a_normal_machine() {
    let mut w = world();
    let (orchestrator, root_pid, _) = w.orchestrator();
    assert!(headwork_adapters::proc::kill_tree(root_pid).unwrap());
    assert!(w.store.current_park().unwrap().is_none());
    let env = env!(w);
    let opts = logon_options(&w, &[&orchestrator]);
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(!report.is_nothing_parked(), "{report:?}");
    assert!(report.orchestrator.is_some(), "{report:?}");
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
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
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
            process(9002, "headwork.exe", &["headwork", "dash"], None),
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
        report.problems.iter().any(|p| p.contains("dash 9002")),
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
    let w = world();
    let env = env!(w);
    assert!(
        headwork::ops::restart::would_end_itself(&w.store, &env, true).unwrap(),
        "in a pane"
    );
    assert!(
        !headwork::ops::restart::would_end_itself(&w.store, &env, false).unwrap(),
        "no pane and no orchestrator above it"
    );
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
fn a_park_and_resume_with_no_orchestrator_notify_and_leave_the_summary_for_the_machine_panel() {
    let mut w = world();
    assert!(
        w.store.live_orchestrator_session().unwrap().is_none(),
        "no orchestrator session is in the store"
    );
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
    assert!(parked.orchestrator.is_none(), "{parked:?}");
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
    assert!(resumed.orchestrator.is_none(), "{resumed:?}");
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

    let route = headwork::ops::dash::route("GET", "/api/machine", Some("127.0.0.1:8740"), 8740);
    let answer = headwork::ops::dash::answer(&w.home.store_path(), &route);
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );
    let view: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(view["mode"], "normal", "{view}");
    assert_eq!(view["park"]["id"], parked.park, "{view}");
    assert_eq!(view["park"]["summary_text"], written.as_str(), "{view}");
    assert!(
        view["park"]["summary_text"]
            .as_str()
            .unwrap()
            .contains("sand"),
        "the summary names the resumed task: {view}"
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
fn with_the_orchestrator_off_park_and_resume_leave_a_running_orchestrator_alone() {
    let mut w = world_with("\n[orchestrator]\nenabled = false\n");
    let (sand, sand_session, _) = w.working("sand");
    let (orchestrator, root_pid, _) = w.orchestrator();
    let surface = w.seen_in("Workspace 1", &orchestrator);
    let env = env!(w);
    let report = park(&mut w.store, &env, quick(400)).unwrap();
    assert!(
        report.orchestrator.is_none(),
        "no orchestrator parked: {report:?}"
    );
    assert!(
        !w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("send {surface} "))),
        "the orchestrator is not asked for a recap: {:?}",
        w.host.calls()
    );
    assert_eq!(w.events_of("orchestrator-asked"), 0, "no ask logged");
    assert!(
        is_alive(root_pid).unwrap(),
        "its processes are left running"
    );
    assert_eq!(w.state(&sand), TaskState::Parked, "the worker is parked");
    let claude_dir = claude_dir_with(&w, &[&sand_session]);
    let env = env!(w);
    let opts = ResumeOptions {
        logon: true,
        wait_for_host: Duration::ZERO,
        claude_dir,
    };
    let report = resume(
        &mut w.store,
        &env,
        &headwork_adapters::git::FakeGit::new(),
        &opts,
    )
    .unwrap();
    assert!(
        report.orchestrator.is_none(),
        "none brought back: {report:?}"
    );
    assert_eq!(orchestrator_panes(&w), 0, "no orchestrator pane opens");
}

#[test]
fn with_the_orchestrator_off_launching_it_refuses_with_a_pointer_to_the_dashboard() {
    let w = world_with("\n[orchestrator]\nenabled = false\n");
    std::fs::create_dir_all(w.home.root()).unwrap();
    std::fs::write(
        w.home.root().join("config.toml"),
        format!(
            "[machine]\nhost = \"wmux\"\n\n[orchestrator]\nenabled = {}\n",
            w.config.orchestrator.enabled
        ),
    )
    .unwrap();
    let start = OrchestratorStart {
        name: "orchestrator".to_owned(),
        agent: None,
        prompt: "NEW PROMPT".to_owned(),
        model: None,
        effort: None,
        mode: PermissionMode::Auto,
        origin: OrchestratorOrigin::New,
    };
    let error = headwork::ops::launch::launch_orchestrator(&w.home, &start)
        .unwrap_err()
        .to_string();
    assert_eq!(error, headwork::ops::launch::ORCHESTRATOR_OFF);
    assert!(error.contains("headwork dash"), "{error}");
    let sessions = w.store.live_orchestrator_session().unwrap();
    assert!(sessions.is_none(), "no session recorded");
}
