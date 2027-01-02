//! The tick against the fake host, the fake git host, fake disks and a temporary home: one test per finding.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::lost::{self, Lost, LostCause};
use headwork::ops::rules::RuleFiles;
use headwork::ops::spawn::{SpawnRequest, spawn_shaped};
use headwork::ops::tick::{
    DELETE_WORKTREE, KEEP_WORKTREE, Status, TRUST_FOLDER, TickCache, TickEnv, TickReport, tick,
    tick_pass,
};
use headwork::ops::update::{ReleaseWatch, Started, UpdateLock, UpdateStarter, UpdateState};
use headwork_adapters::disk::{FakeDisks, volume_of};
use headwork_adapters::git::{FakeGit, PrInfo, PrState};
use headwork_adapters::host::fake::{FAKE_PID_BASE, FakeHost};
use headwork_adapters::host::{
    SidebarStatus, SurfaceId, TerminalHost, UnreachableSession, WorkspaceId,
};
use headwork_adapters::proc::is_alive;
use headwork_core::TaskShape;
use headwork_core::config::ParkPolicy;
use headwork_core::lifecycle::SessionFacts;
use headwork_core::tick_cadence::Pass;
use headwork_core::watch::Limits;
use headwork_core::watch::TickStage;
use headwork_core::{
    Actor, Config, FindingId, MachineMode, Model, PermissionMode, ProjectName, SessionState, Slug,
    TaskRequest, TaskState, Trigger,
};
use headwork_store::{EventFilter, NewJob, PrSeen, Store, Task};

const GIB: u64 = 1024 * 1024 * 1024;
const SLEEPER_ROLE: &str = "HEADWORK_TICK_ROLE";

struct World {
    shape: TaskShape<headwork_store::TaskId>,
    home: Home,
    config: Config,
    config_text: String,
    store: Store,
    host: FakeHost,
    git: FakeGit,
    disks: FakeDisks,
    limits: Limits,
    brief: PathBuf,
    children: Vec<Child>,
    updates: FakeStarter,
    watch: FakeWatch,
    slots: headwork::ops::waiting::FakeSlots,
    acting: &'static [TickStage],
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

/// Records the updates the tick starts instead of starting them.
#[derive(Debug, Default)]
struct FakeStarter {
    started: std::cell::RefCell<Vec<Vec<String>>>,
}

impl UpdateStarter for FakeStarter {
    fn start(&self, args: &[String]) -> anyhow::Result<Started> {
        self.started.borrow_mut().push(args.to_vec());
        Ok(Started {
            pid: 99,
            note: None,
        })
    }
}

/// Answers the update reminder's poll from the installed tag and the newest tag a test sets.
#[derive(Debug, Default)]
struct FakeWatch {
    installed: std::cell::RefCell<Option<String>>,
    newest: std::cell::RefCell<Option<String>>,
    asked: std::cell::Cell<usize>,
}

impl FakeWatch {
    fn set(&self, installed: &str, newest: &str) {
        *self.installed.borrow_mut() = Some(installed.to_owned());
        *self.newest.borrow_mut() = Some(newest.to_owned());
    }
}

impl ReleaseWatch for FakeWatch {
    fn installed(&self) -> Option<headwork_core::update::Version> {
        self.installed
            .borrow()
            .as_deref()
            .and_then(headwork_core::update::Version::from_tag)
    }

    fn latest(
        &self,
        _repo: &str,
        _etag: Option<&str>,
    ) -> Result<headwork_adapters::release::Fetched, headwork_adapters::release::ReleaseError> {
        self.asked.set(self.asked.get() + 1);
        let tag = self.newest.borrow().clone().unwrap_or_default();
        Ok(headwork_adapters::release::Fetched::Fresh {
            release: headwork_adapters::release::ReleaseInfo {
                tag,
                published_at: headwork_core::update::format_utc(headwork::ops::update::now_ms()),
                assets: Vec::new(),
            },
            etag: None,
        })
    }
}

const fn roomy_limits() -> Limits {
    Limits {
        disk_warn: 15 * GIB,
        disk_stop: 5 * GIB,
        spawn_timeout: 120,
        ask_remind: 7200,
        merged_grace: 600,
        merged_idle: 3600,
        closing_grace: 60,
    }
}

fn world_with(enforce: bool) -> World {
    world_extra(enforce, "")
}

fn world_extra(enforce: bool, extra: &str) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n\
         [project.demo]\nmain = \"{main_text}\"\nworktree_new = \"builtin\"\nworktree_remove = \"builtin\"\n\
         worktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\nmerge = \"deliver\"\n\
         main_only = [\"probe\"]\nallowed_repos = [\"acme/demo\"]\n{extra}"
    );
    let mut config = Config::parse_tuned(&text, "test").unwrap();
    config.watch.exit_grace_s = 1;
    config.dispatch.analysis_runner = false;
    config.dispatch.max_in_progress_per_project = 0;
    let config_text = text;
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let hash = RuleFiles::load(&home, &config).unwrap().hash().to_owned();
    store.observe_rules(&hash, Actor::User).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    let disks = FakeDisks::new();
    disks.set(dir.path(), 100 * GIB);
    disks.set(&home.expand("~/.claude"), 100 * GIB);
    World {
        shape: if extra.contains("[leads]") {
            TaskShape::Lead
        } else {
            TaskShape::Plain
        },
        dir,
        home,
        config,
        config_text,
        store,
        host: FakeHost::new(),
        git: FakeGit::new(),
        disks,
        limits: roomy_limits(),
        brief,
        children: Vec::new(),
        updates: FakeStarter::default(),
        watch: FakeWatch::default(),
        slots: headwork::ops::waiting::FakeSlots::default(),
        acting: if enforce { ACTING_STAGES } else { &[] },
    }
}

const ACTING_STAGES: &[TickStage] = &[TickStage::DroppedClose];

fn world() -> World {
    world_with(false)
}

fn spawn_task(w: &mut World, slug: &str) -> Task {
    spawn_kind(w, slug, "task", false)
}

fn spawn_in_main(w: &mut World, slug: &str) -> Task {
    spawn_kind(w, slug, "probe", true)
}

fn spawn_kind(w: &mut World, slug: &str, kind: &str, in_main: bool) -> Task {
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: kind.to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main,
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
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    spawn_shaped(&mut w.store, &env, &request, w.shape)
        .unwrap()
        .0
}

fn run_tick(w: &mut World) -> TickReport {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Tick,
    };
    tick(
        &mut w.store,
        &TickEnv {
            env: &env,
            git: &w.git,
            disks: &w.disks,
            temp: w.dir.path(),
            limits: w.limits,
            updates: &w.updates,
            watch: &w.watch,
            slots: &w.slots,
            also_acting: w.acting,
        },
    )
    .unwrap()
}

fn start(w: &mut World, task: &Task, launcher: u32, claude: u32) -> String {
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store
        .session_launched(&session.id, launcher, claude, "job")
        .unwrap();
    let version = w.store.rules_version().unwrap().version;
    w.store
        .set_rules_seen(&session.id, Some(task.id), &injection(version))
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    session.id
}

fn working(w: &mut World, slug: &str) -> (Task, String) {
    let task = spawn_task(w, slug);
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    let session = start(w, &task, pid, pid);
    (w.store.task(task.id).unwrap(), session)
}

fn state(w: &World, task: &Task) -> TaskState {
    w.store.task(task.id).unwrap().state
}

fn count(w: &World, kind: &str) -> usize {
    w.store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .count()
}

fn rules(report: &TickReport) -> Vec<(FindingId, Status)> {
    report.lines.iter().map(|l| (l.rule, l.status)).collect()
}

fn pr(state: PrState) -> PrInfo {
    PrInfo {
        repo: "acme/demo".to_owned(),
        number: 7,
        url: "https://github.com/acme/demo/pull/7".to_owned(),
        state,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    }
}

fn sleeper() -> Child {
    Command::new(std::env::current_exe().unwrap())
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
        .unwrap()
}

fn wait_dead(pid: u32) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if !is_alive(pid).unwrap() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
#[ignore = "a helper started by the tick tests"]
fn helper_sleeper() {
    if std::env::var_os(SLEEPER_ROLE).is_some() {
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[test]
fn a_quiet_world_reports_nothing_and_asecond_tick_adds_no_events() {
    let mut w = world();
    working(&mut w, "sand");
    let first = run_tick(&mut w);
    assert!(first.lines.is_empty(), "{:?}", first.lines);
    let events = count(&w, "finding");
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), events, "idempotent");
}

/// The task's running panes, as the host lists them.
fn panes_of(w: &World, task: &Task) -> Vec<headwork_adapters::host::Pane> {
    let label = format!("{}/{}", task.project(), task.slug());
    w.host
        .panes()
        .unwrap()
        .into_iter()
        .filter(|pane| pane.running && pane.label == label)
        .collect()
}

fn newest_session(w: &World, task: &Task) -> headwork_store::SessionRow {
    w.store.session_of(task.id).unwrap().unwrap()
}

/// Runs a tick for which every session that is still starting has had its time.
fn overdue_tick(w: &mut World) -> TickReport {
    let limit = std::mem::replace(&mut w.limits.spawn_timeout, 0);
    let report = run_tick(w);
    w.limits.spawn_timeout = limit;
    report
}

fn applied(report: &TickReport, rule: FindingId) -> bool {
    rules(report).contains(&(rule, Status::Applied))
}

#[test]
fn a_session_that_never_starts_gets_three_tries_then_the_task_fails_and_the_user_is_asked_once() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let first = newest_session(&w, &task);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "inside the timeout");
    assert_eq!(count(&w, "launch-retry"), 0, "nothing done yet");

    let report = overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "started again");
    assert_eq!(
        rules(&report),
        [(FindingId::LaunchRetry, Status::Applied)],
        "finding"
    );
    let second = newest_session(&w, &task);
    assert_ne!(second.id, first.id, "a new session");
    assert_eq!(
        w.store.session(&first.id).unwrap().unwrap().0.state,
        SessionState::Gone,
        "the first is over"
    );
    let panes = panes_of(&w, &task);
    assert_eq!(panes.len(), 1, "the first pane was closed: {panes:?}");
    assert!(
        panes[0]
            .command
            .contains(&format!("--session {}", second.id)),
        "{panes:?}"
    );
    assert!(
        !panes[0].command.contains("--fresh"),
        "no recap to read: {panes:?}"
    );
    assert_eq!(told(&w, "demo-sand"), 0, "nothing to tell yet");

    run_tick(&mut w);
    assert_eq!(
        newest_session(&w, &task).id,
        second.id,
        "the second start has its own time"
    );
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "a third try");
    assert_eq!(count(&w, "launch-retry"), 2, "each try has its event");
    assert_ne!(newest_session(&w, &task).id, second.id, "a new session");
    assert_eq!(panes_of(&w, &task).len(), 1, "one pane at a time");
    assert_eq!(told(&w, "demo-sand"), 0, "still nothing to tell");
    let report = overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "the third failed too");
    assert!(applied(&report, FindingId::SpawnTimeout), "{report:?}");
    assert!(panes_of(&w, &task).is_empty(), "nothing is left");
    assert_eq!(told(&w, "demo-sand could not be started"), 1, "asked");
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "never a fourth try");
    assert_eq!(count(&w, "launch-retry"), 2, "two retries");
    assert_eq!(
        told(
            &w,
            "demo-sand could not be started. What should headwork do? 1 "
        ),
        1,
        "asked once: {:?}",
        w.host.calls()
    );
}

/// Moves the events of `kind` of the task's newest session `seconds` into the past.
fn age_sign(w: &World, task: &Task, kind: &str, seconds: u32) {
    let session = newest_session(w, task).id;
    sql_for(
        w,
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds')
             WHERE session_id = '{session}' AND type = '{kind}'"
        ),
    );
}

const OPENING: [&str; 3] = ["session-recorded", "session-workspace", "session-placed"];

#[test]
fn a_slow_open_does_not_use_up_the_wait_of_a_start() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    age_sign(&w, &task, "session-recorded", 500);
    age_sign(&w, &task, "session-workspace", 400);
    age_sign(&w, &task, "session-placed", 110);
    run_tick(&mut w);
    assert_eq!(
        count(&w, "launch-retry"),
        0,
        "it has its time from the pane"
    );
    age_sign(&w, &task, "session-placed", 121);
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "silent for too long");
}

#[test]
fn a_workspace_the_host_named_is_a_sign_of_life() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let session = newest_session(&w, &task).id;
    sql_for(
        &w,
        &format!("DELETE FROM events WHERE session_id = '{session}' AND type = 'session-placed'"),
    );
    age_sign(&w, &task, "session-recorded", 130);
    age_sign(&w, &task, "session-workspace", 10);
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 0, "the pane is being asked for");
    age_sign(&w, &task, "session-workspace", 121);
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "silent for too long");
}

#[test]
fn an_error_of_the_host_starts_the_wait_anew() {
    let mut w = world();
    w.host.answer_spawn_late();
    let task = spawn_task(&mut w, "sand");
    age_sign(&w, &task, "session-recorded", 500);
    age_sign(&w, &task, "session-workspace", 400);
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 0, "the host only just answered");
}

#[test]
fn a_launcher_that_starts_late_in_the_wait_is_not_ended() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    for kind in OPENING {
        age_sign(&w, &task, kind, 130);
    }
    let child = sleeper();
    let session = newest_session(&w, &task).id;
    w.store
        .session_launched(&session, child.id(), child.id(), "job")
        .unwrap();
    w.children.push(child);
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 0, "it is on its way");
    assert_eq!(newest_session(&w, &task).id, session, "the same session");
    assert_eq!(panes_of(&w, &task).len(), 1, "its pane stays");
}

#[test]
fn every_further_try_waits_twice_as_long() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    for (attempt, wait) in [(1, 120), (2, 240), (3, 480)] {
        for (silent, given_up) in [(wait - 10, false), (wait + 1, true)] {
            let session = newest_session(&w, &task).id;
            for kind in OPENING {
                age_sign(&w, &task, kind, silent);
            }
            run_tick(&mut w);
            let over =
                newest_session(&w, &task).id != session || state(&w, &task) == TaskState::Failed;
            assert_eq!(over, given_up, "try {attempt} after {silent} s");
        }
    }
    assert_eq!(state(&w, &task), TaskState::Failed, "three tries");
}

#[test]
fn a_start_the_host_answers_with_an_error_is_judged_by_its_session_alone() {
    let mut w = world();
    w.host.answer_spawn_late();
    let task = spawn_task(&mut w, "sand");
    assert_eq!(state(&w, &task), TaskState::Spawning, "not written off");
    assert_eq!(count(&w, "launch-error"), 1, "the error is logged");
    assert_eq!(panes_of(&w, &task).len(), 1, "the host made the pane");
    let session = newest_session(&w, &task).id;
    run_tick(&mut w);
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &task, pid, pid);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "it came up late");
    assert_eq!(newest_session(&w, &task).id, session, "the same session");
    assert_eq!(count(&w, "launch-retry"), 0, "no second start");
}

#[test]
fn a_pane_the_host_never_named_is_closed_before_the_second_start() {
    let mut w = world();
    w.host.answer_spawn_late();
    let task = spawn_task(&mut w, "sand");
    let session = newest_session(&w, &task);
    assert_eq!(session.host_surface, None, "the host named no pane");
    let left = panes_of(&w, &task)[0].surface.clone();
    overdue_tick(&mut w);
    let panes = panes_of(&w, &task);
    assert_eq!(panes.len(), 1, "one pane: {panes:?}");
    assert_ne!(panes[0].surface, left, "the new one");
}

#[test]
fn a_start_the_host_refuses_every_time_fails_and_says_why() {
    let mut w = world();
    w.host.fail_spawn();
    let task = spawn_task(&mut w, "sand");
    assert_eq!(state(&w, &task), TaskState::Spawning, "looked at later");
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "tried again");
    let retries = events_named(&w, "launch-retry");
    assert!(
        retries[0].data["error"]
            .as_str()
            .is_some_and(|error| error.contains("not a pane id")),
        "{retries:?}"
    );
    overdue_tick(&mut w);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "three is enough");
    let why = w
        .host
        .calls()
        .iter()
        .filter(|call| {
            call.contains("demo-sand could not be started") && call.contains("not a pane id")
        })
        .count();
    assert_eq!(why, 1, "the user learns why: {:?}", w.host.calls());
}

#[test]
fn a_start_that_fails_once_works_the_second_time_and_keeps_its_item() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    w.host.fail_spawn();
    let task = spawn_task(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    w.host.heal_spawn();
    overdue_tick(&mut w);
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &task, pid, pid);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "it runs");
    let item = w.store.backlog_item(ids[0]).unwrap();
    assert_eq!(
        item.draft.status,
        headwork_core::backlog::BacklogStatus::InProgress,
        "never blocked"
    );
    assert_eq!(item.task.map(|t| t.id), Some(task.id.0), "still linked");
}

#[test]
fn a_second_start_waits_while_dispatch_is_paused_or_the_machine_parks() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let first = newest_session(&w, &task).id;
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    overdue_tick(&mut w);
    assert_eq!(newest_session(&w, &task).id, first, "parking");
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    headwork::ops::dispatch::pause(&mut w.store, None, Actor::User).unwrap();
    overdue_tick(&mut w);
    assert_eq!(newest_session(&w, &task).id, first, "paused");
    assert_eq!(state(&w, &task), TaskState::Spawning, "held, not failed");
    assert_eq!(count(&w, "launch-retry"), 0, "the retry is not used up");
}

#[test]
fn a_host_that_cannot_run_uses_up_no_retry() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    w.host.set_unrunnable(true);
    overdue_tick(&mut w);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "held");
    assert_eq!(count(&w, "launch-retry"), 0, "not tried");
    w.host.set_unrunnable(false);
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "tried once the host runs");
}

/// Takes a queued task to `spawning` and stops there, as a start whose worktree is still being made does.
fn preparing(w: &mut World, slug: &str) -> Task {
    let task = queued_task(w, slug, None);
    w.store.start_task(task.id, Actor::User).unwrap();
    task
}

fn age_start(w: &World, task: &Task, seconds: u32) {
    sql_for(
        w,
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE task_id = {} AND
             type = 'transition' AND json_extract(data, '$.to') = 'spawning'",
            task.id.0
        ),
    );
}

#[test]
fn a_start_whose_worktree_is_still_being_made_is_left_alone() {
    let mut w = world();
    let task = preparing(&mut w, "sand");
    age_start(&w, &task, 590);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "still being made");
    assert_eq!(count(&w, "launch-retry"), 0, "no second start beside it");
    age_start(&w, &task, 610);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "its maker is gone");
    assert_eq!(
        count(&w, "launch-retry"),
        0,
        "a half-made folder is not used"
    );
    assert_eq!(told(&w, "worktree was never finished"), 1, "told");
}

#[test]
fn a_session_of_an_earlier_start_says_nothing_about_a_start_that_is_being_made() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    w.store
        .transition(
            task.id,
            &Trigger::Resume {
                machine: MachineMode::Normal,
            },
            Actor::User,
        )
        .unwrap();
    overdue_tick(&mut w);
    assert_eq!(
        count(&w, "launch-retry"),
        0,
        "the old session is not judged"
    );
    assert_eq!(state(&w, &task), TaskState::Spawning, "left alone");
}

#[test]
fn a_pane_the_host_never_named_is_recorded_by_its_launcher() {
    let mut w = world();
    w.host.answer_spawn_late();
    let task = spawn_task(&mut w, "sand");
    let session = newest_session(&w, &task);
    assert!(session.host_workspace.is_some(), "where it was to open");
    let pane = panes_of(&w, &task)[0].surface.clone();
    headwork::ops::launch::record_own_surface(&mut w.store, &session, Some(pane.as_str())).unwrap();
    assert_eq!(surface_of(&w, &task), pane.0, "its own pane");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &task, pid, pid);
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::OrphanPane),
        "{report:?}"
    );
    let known = newest_session(&w, &task);
    headwork::ops::launch::record_own_surface(&mut w.store, &known, Some("elsewhere:9")).unwrap();
    assert_eq!(surface_of(&w, &task), pane.0, "a known pane stays");
}

#[test]
fn a_session_that_starts_while_another_is_handled_is_not_ended() {
    let mut w = world();
    let first = spawn_task(&mut w, "sand");
    let second = spawn_task(&mut w, "rock");
    for task in [&first, &second] {
        let child = sleeper();
        let session = newest_session(&w, task).id;
        w.store
            .session_launched(&session, child.id(), child.id(), "job")
            .unwrap();
        w.children.push(child);
    }
    let path = w.home.store_path();
    let id = second.id.0;
    let began = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        rusqlite::Connection::open(path)
            .unwrap()
            .execute("UPDATE tasks SET state = 'working' WHERE id = ?1", [id])
            .unwrap();
    });
    w.limits.spawn_timeout = 0;
    run_pass(&mut w, Pass::Fast, &mut TickCache::default());
    began.join().unwrap();
    assert_eq!(count(&w, "launch-retry"), 1, "only the first");
    assert_eq!(state(&w, &second), TaskState::Working, "it runs");
    assert_eq!(
        newest_session(&w, &second).state,
        SessionState::Live,
        "its session was not touched"
    );
    assert_eq!(panes_of(&w, &second).len(), 1, "nor its pane");
}

#[test]
fn a_session_that_ended_at_the_trust_prompt_holds_nothing_back() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    overdue_tick(&mut w);
    assert!(w.store.topic_ask(task.id, "trust").unwrap().is_some());
    assert_eq!(count(&w, "launch-retry"), 0, "held while asked");
    let session = newest_session(&w, &task).id;
    w.store
        .session_exited(&session, Some(1), SessionState::Ended)
        .unwrap();
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "started again");
    assert!(
        w.store.topic_ask(task.id, "trust").unwrap().is_none(),
        "the ask is retired"
    );
}

#[test]
fn a_start_given_up_while_claude_started_ends_its_own_claude_only() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let first = newest_session(&w, &task).id;
    let (mut late, current) = (sleeper(), sleeper());
    w.store
        .session_launched(&first, late.id(), late.id(), "job")
        .unwrap();
    headwork::ops::launch::end_if_superseded(&w.home, &w.store, &task, &first).unwrap();
    assert!(late.try_wait().unwrap().is_none(), "the newest one runs on");
    let second = headwork_store::NewSession {
        id: "the-second-start".to_owned(),
        task_id: Some(task.id),
        role: headwork_core::Role::Worker,
        rc_name: "demo-sand".to_owned(),
        host: "zellij".to_owned(),
        host_workspace: None,
        host_surface: None,
    };
    w.store.record_session(&second, Actor::Tick).unwrap();
    w.store
        .session_launched(&second.id, current.id(), current.id(), "job")
        .unwrap();
    let error =
        headwork::ops::launch::end_if_superseded(&w.home, &w.store, &task, &first).unwrap_err();
    assert!(format!("{error:#}").contains("given up"), "{error:#}");
    assert!(wait_dead(late.id()), "the late claude is ended");
    late.wait().unwrap();
    assert!(!wait_dead(current.id()), "the second start's runs on");
    assert_eq!(count(&w, "late-launch-refused"), 1, "logged");
    w.children.push(current);
}

/// Puts a program named `claude` alone in a folder: a script that stays, or on Windows a copy of the test build, which
/// leaves at once over arguments it does not know.
fn fake_claude(w: &World) -> PathBuf {
    let bin = w.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(windows)]
    std::fs::copy(env!("CARGO_BIN_EXE_headwork"), bin.join("claude.exe")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let program = bin.join("claude");
        std::fs::write(&program, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

#[test]
fn a_launcher_whose_start_is_given_up_as_claude_starts_ends_that_claude() {
    let mut w = world();
    std::fs::write(w.home.root().join("config.toml"), &w.config_text).unwrap();
    let task = spawn_task(&mut w, "sand");
    let first = newest_session(&w, &task).id;
    sql_for(
        &w,
        &format!(
            "CREATE TRIGGER second_start AFTER UPDATE OF claude_pid ON sessions WHEN NEW.id = '{first}' BEGIN
             INSERT INTO sessions (id, task_id, role, rc_name, runtime, host, state, started_at)
             VALUES ('the-second-start', {}, 'worker', 'demo-sand', 'pane', 'zellij', 'starting', '2999-01-01T00:00:00.000Z');
             END",
            task.id.0
        ),
    );
    let mut paths = vec![fake_claude(&w)];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["launch", "--task", &task.id.to_string()])
        .args(["--session", &first, "--home"])
        .arg(w.home.root())
        .env("PATH", std::env::join_paths(paths).unwrap())
        .env("HEADWORK_CLAUDE_JSON", w.home.root().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.home.root().join(".claude"))
        .output_logged()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "refused: {error}");
    assert!(error.contains("its claude was ended"), "{error}");
    let late = w.store.session(&first).unwrap().unwrap().0;
    assert!(
        wait_dead(late.claude_pid.unwrap()),
        "claude had started, and is gone"
    );
    assert_eq!(count(&w, "late-launch-refused"), 1, "logged");
}

#[test]
fn a_part_is_not_started_again_before_its_lead_is_back() {
    let mut w = world_extra(false, LEADS);
    let (lead, _) = working(&mut w, "plan");
    let (part, _) = working_part(&mut w, &lead, "part");
    sql_for(
        &w,
        &format!(
            "UPDATE tasks SET state = 'spawning' WHERE id = {}",
            part.id.0
        ),
    );
    sql_for(
        &w,
        &format!(
            "UPDATE tasks SET state = 'interrupted' WHERE id = {}",
            lead.id.0
        ),
    );
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 0, "its lead is not back");
}

#[test]
fn a_resume_that_did_not_start_is_started_again_from_its_recap() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    w.store
        .add_recap(
            &headwork_store::NewRecap {
                task_id: Some(task.id),
                session_id: None,
                kind: headwork_core::RecapKind::Session,
                body: "the dunes are half done",
            },
            Actor::Worker,
        )
        .unwrap();
    interrupted_for(&w, &task, 700);
    w.host.fail_spawn();
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "not confirmed");
    assert_eq!(
        auto_resume_events(&w)[0].data["outcome"],
        "unconfirmed",
        "logged as such"
    );
    w.host.heal_spawn();
    let handoff = w.home.handoff_path(&task.name);
    std::fs::remove_file(&handoff).unwrap();
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "started again");
    let panes = panes_of(&w, &task);
    assert!(
        panes[0].command.contains("--fresh --crash"),
        "from the brief and the recap: {panes:?}"
    );
    let text = std::fs::read_to_string(&handoff).unwrap();
    assert!(text.contains("the dunes are half done"), "{text}");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &task, pid, pid);
    close_pane(&w, &task);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "lost once more");
}

#[test]
fn every_start_of_a_task_has_its_own_retry() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "the first start");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &task, pid, pid);
    close_pane(&w, &task);
    run_tick(&mut w);
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "resumed");
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 2, "the resume has its own");
    overdue_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 3, "two of them");
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "and no more");
}

#[test]
fn a_declined_trust_prompt_is_not_asked_again() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    run_tick(&mut w);
    let ask = w.store.topic_ask(task.id, "trust").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, headwork::ops::tick::DONT_TRUST_FOLDER, Actor::User)
        .unwrap();
    run_tick(&mut w);
    w.host.set_screen(&surface, "");
    overdue_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "the user said no");
    assert_eq!(count(&w, "launch-retry"), 0, "not started again");
}

#[test]
fn a_vanished_pane_interrupts_the_task() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.host
        .close_surface(&SurfaceId(session.host_surface.unwrap()))
        .unwrap();
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
    assert_eq!(
        rules(&report),
        [(FindingId::PaneLost, Status::Applied)],
        "finding"
    );
    assert_eq!(told(&w, "demo-sand"), 0, "{:?}", w.host.calls());
}

#[test]
fn a_dead_launcher_interrupts_the_task() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    start(&mut w, &task, FAKE_PID_BASE, FAKE_PID_BASE);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
}

fn reconcile(w: &mut World) -> Vec<Lost> {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    lost::reconcile(&mut w.store, &env).unwrap()
}

#[test]
fn reconcile_interrupts_a_task_whose_launcher_is_gone_and_leaves_live_ones() {
    let mut w = world();
    let gone = spawn_task(&mut w, "gone");
    start(&mut w, &gone, FAKE_PID_BASE, FAKE_PID_BASE);
    let (live, _) = working(&mut w, "live");
    let moved = reconcile(&mut w);
    assert_eq!(
        moved,
        [Lost {
            task: gone.id,
            from: TaskState::Working,
            cause: LostCause::Launcher
        }],
        "only the dead one"
    );
    assert_eq!(state(&w, &gone), TaskState::Interrupted, "interrupted");
    assert_eq!(state(&w, &live), TaskState::Working, "the live one runs on");
    let session = w.store.session_of(gone.id).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Gone, "the session is gone");
    assert!(reconcile(&mut w).is_empty(), "a second run changes nothing");
}

#[test]
fn reconcile_interrupts_a_task_whose_session_ended_while_its_launcher_lingers() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    let moved = reconcile(&mut w);
    assert_eq!(moved.len(), 1, "moved");
    assert_eq!(moved[0].cause, LostCause::SessionEnded, "cause");
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
}

#[test]
fn a_lost_session_the_host_deleted_says_so_in_the_event_and_the_recap() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let surface = w.store.session_of(task.id).unwrap().unwrap().host_surface;
    assert!(surface.is_some(), "the fake host recorded a surface");
    w.host.set_session_deleted(true);
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    assert_eq!(reconcile(&mut w).len(), 1, "moved");
    let recap = w.store.latest_recap(task.id).unwrap().unwrap().body;
    assert!(
        recap.contains("the Zellij session was deleted (gone without a headwork close)"),
        "{recap}"
    );
    assert_eq!(count(&w, "host-session-deleted"), 1, "event");
}

#[test]
fn a_lost_session_the_host_still_has_keeps_the_plain_recap() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    assert_eq!(reconcile(&mut w).len(), 1, "moved");
    let recap = w.store.latest_recap(task.id).unwrap().unwrap().body;
    assert!(!recap.contains("Zellij session was deleted"), "{recap}");
    assert_eq!(count(&w, "host-session-deleted"), 0, "no event");
}

#[test]
fn the_tick_gives_the_host_a_chance_to_touch_untouched_sessions() {
    let mut w = world();
    working(&mut w, "sand");
    assert!(
        count(&w, "host-session-touched") >= 1,
        "a new workspace was touched"
    );
    run_tick(&mut w);
    assert!(
        w.host.calls().contains(&"touch-untouched".to_owned()),
        "{:?}",
        w.host.calls()
    );
}

#[test]
fn every_stage_a_full_pass_runs_is_listed_in_the_cadence_table_in_run_order() {
    let mut w = world();
    let report = run_tick(&mut w);
    let ran: Vec<&str> = report.stages.iter().map(|s| s.stage.as_str()).collect();
    let listed: Vec<&str> = headwork_core::tick_cadence::STAGES
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(
        ran, listed,
        "tick_pass and STAGES name the same stages in the same order"
    );
}

#[test]
fn reconcile_waits_while_the_machine_parks() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    start(&mut w, &task, FAKE_PID_BASE, FAKE_PID_BASE);
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    assert!(reconcile(&mut w).is_empty(), "parking owns the task");
    assert_eq!(state(&w, &task), TaskState::Working, "unchanged");
}

#[test]
fn the_board_command_shows_a_task_whose_process_is_gone_as_interrupted() {
    let mut w = world();
    std::fs::write(w.home.root().join("config.toml"), &w.config_text).unwrap();
    let task = spawn_task(&mut w, "sand");
    start(&mut w, &task, FAKE_PID_BASE, FAKE_PID_BASE);
    let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["board", "--json"])
        .env("HEADWORK_HOME", w.home.root())
        .env("HEADWORK_CLAUDE_JSON", w.home.root().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.home.root().join(".claude"))
        .output_logged()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let board: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(board["tasks"][0]["state"], "interrupted", "{text}");
    assert_eq!(
        state(&w, &task),
        TaskState::Interrupted,
        "recorded in the store"
    );
}

#[test]
fn a_park_in_progress_hides_lost_panes() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.store
        .set_machine_mode(MachineMode::Parking, Actor::User)
        .unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.host
        .close_surface(&SurfaceId(session.host_surface.unwrap()))
        .unwrap();
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Working,
        "parking owns the task"
    );
}

#[test]
fn a_pane_no_task_owns_is_reported_once_and_cleared_when_it_goes() {
    let mut w = world();
    let pane = w.host.add_foreign_pane("demo", "demo/stray", FAKE_PID_BASE);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::OrphanPane, Status::Standing)],
        "reported"
    );
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c.starts_with("notify") && c.contains("demo/stray")),
        "{:?}",
        w.host.calls()
    );
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), 1, "logged once");
    w.host.exit(&pane.agent);
    run_tick(&mut w);
    assert_eq!(count(&w, "finding-cleared"), 1, "cleared");
}

#[test]
fn a_pane_of_an_unknown_project_is_not_ours() {
    let mut w = world();
    w.host
        .add_foreign_pane("other", "other/stray", FAKE_PID_BASE);
    assert!(run_tick(&mut w).lines.is_empty(), "ignored");
}

#[test]
fn pull_requests_move_a_task_through_review_to_merged() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::InReview, "open PR");
    assert_eq!(
        rules(&report),
        [(FindingId::PrOpened, Status::Applied)],
        "opened"
    );
    w.git.set("sand", pr(PrState::Merged));
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "merged PR");
    assert_eq!(
        rules(&report),
        [(FindingId::PrMerged, Status::Applied)],
        "merged"
    );
    assert_eq!(
        w.store.board(false).unwrap().tasks[0]
            .pr
            .as_ref()
            .unwrap()
            .state,
        "merged",
        "recorded"
    );
}

#[test]
fn the_tick_tells_the_host_exactly_the_recorded_pull_requests_not_merged_yet() {
    let mut w = world();
    let (_open, _) = working(&mut w, "sand");
    let (_done, _) = working(&mut w, "gravel");
    w.git.set("sand", pr(PrState::Open));
    run_tick(&mut w);
    let told = w.git.prefetched();
    assert_eq!(told.len(), 1, "once a pass: {told:?}");
    assert!(told[0].is_empty(), "nothing recorded yet: {told:?}");
    run_tick(&mut w);
    let told = w.git.prefetched();
    assert_eq!(told.len(), 2);
    assert_eq!(
        told[1],
        [pr(PrState::Open).url],
        "the one recorded open pull request, and no listing of the repository"
    );
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    run_tick(&mut w);
    let told = w.git.prefetched();
    assert!(
        told.last().unwrap().is_empty(),
        "a merged one is final and not asked again: {told:?}"
    );
}

#[test]
fn the_tick_stores_the_checks_review_and_conflicts_of_a_pull_request_and_their_changes() {
    use headwork_core::{ChecksState, Mergeable, PrFacts, ReviewDecision};
    let mut w = world();
    let (_task, _) = working(&mut w, "sand");
    let mut open = pr(PrState::Open);
    open.facts = PrFacts {
        checks: ChecksState::Pending,
        mergeable: Mergeable::Unknown,
        ..PrFacts::default()
    };
    w.git.set("sand", open.clone());
    run_tick(&mut w);
    let stored = |w: &World| {
        let board = w.store.board(false).unwrap();
        let row = board.tasks[0].pr.clone().unwrap();
        (row.checks, row.mergeable, row.review)
    };
    assert_eq!(
        stored(&w),
        (
            Some(ChecksState::Pending),
            Some(Mergeable::Unknown),
            Some(ReviewDecision::None)
        ),
        "first look"
    );
    open.facts = PrFacts {
        checks: ChecksState::Failing,
        mergeable: Mergeable::Conflicting,
        review: ReviewDecision::ChangesRequested,
        ..PrFacts::default()
    };
    w.git.set("sand", open);
    run_tick(&mut w);
    assert_eq!(
        stored(&w),
        (
            Some(ChecksState::Failing),
            Some(Mergeable::Conflicting),
            Some(ReviewDecision::ChangesRequested)
        ),
        "changed"
    );
    let url = "https://github.com/acme/demo/pull/7";
    let lines = |w: &World| {
        let board = w.store.board(true).unwrap();
        headwork::ops::status::lines(&w.store, &board, &w.config.usage).unwrap()
    };
    let shown = lines(&w);
    assert_eq!(shown[0].prs, [url], "open pull request listed");
    assert_eq!(
        shown[0].pr_badges,
        [headwork_core::kanban::PrBadge {
            url: url.to_owned(),
            checks: ChecksState::Failing,
            mergeable: Mergeable::Conflicting,
        }],
        "badge"
    );
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    let shown = lines(&w);
    assert!(
        shown
            .iter()
            .all(|line| line.prs.is_empty() && line.pr_badges.is_empty()),
        "a merged pull request has no badge"
    );
}

#[test]
fn a_pull_request_merged_while_working_goes_straight_to_merged() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "merged");
}

#[test]
fn an_adopted_pull_request_opened_before_the_task_merges_the_task() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let url = "https://github.com/acme/demo/pull/31";
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "acme/demo",
                number: 31,
                url,
                state: "open",
            },
            Actor::Worker,
        )
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::ReviewOpened { repo_allowed: true },
            Actor::Worker,
        )
        .unwrap();
    w.git.set(
        "teammate-branch",
        PrInfo {
            number: 31,
            url: url.to_owned(),
            created_at: Some("2020-01-01T00:00:00Z".to_owned()),
            ..pr(PrState::Merged)
        },
    );
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Merged,
        "the adopted pull request merged the task"
    );
}

#[test]
fn a_merged_pull_request_of_an_interrupted_task_is_recorded_and_the_task_stays_interrupted() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.store
        .transition(
            task.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Hook,
        )
        .unwrap();
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "nothing moves");
    let recorded = w.store.recorded_prs(task.id).unwrap();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].state, "merged", "recorded as merged");
}

#[test]
fn a_closed_pull_request_sends_the_task_back_to_working() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    run_tick(&mut w);
    w.git.set("sand", pr(PrState::Closed));
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "back to work");
    assert_eq!(
        rules(&report),
        [(FindingId::PrClosed, Status::Applied)],
        "finding"
    );
}

#[test]
fn a_pull_request_of_a_foreign_repository_does_not_open_a_review() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let mut foreign = pr(PrState::Open);
    foreign.repo = "someone/else".to_owned();
    w.git.set("sand", foreign);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "refused");
}

fn second_pr(state: PrState) -> PrInfo {
    PrInfo {
        number: 8,
        url: "https://github.com/acme/demo/pull/8".to_owned(),
        ..pr(state)
    }
}

#[test]
fn a_later_pull_request_takes_a_merged_task_back_to_review() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "first part merged");
    w.git.set("sand-part-two", second_pr(PrState::Open));
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "acme/demo",
                number: 8,
                url: "https://github.com/acme/demo/pull/8",
                state: "open",
            },
            Actor::Worker,
        )
        .unwrap();
    let report = run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::InReview,
        "the second part is open"
    );
    assert_eq!(
        rules(&report),
        [(FindingId::PrOpened, Status::Applied)],
        "opened"
    );
    w.git.set("sand-part-two", second_pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "both parts merged");
}

#[test]
fn a_renamed_branch_is_found_by_its_checked_out_name() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let dir = w.store.worktree_of(task.id).unwrap().unwrap().path;
    git(Path::new(&dir), &["checkout", "-q", "-b", "portal-pistons"]);
    w.git.set("portal-pistons", pr(PrState::Open));
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::InReview,
        "found on the renamed branch"
    );
}

fn merged(w: &mut World, slug: &str) -> Task {
    let (task, _) = working(w, slug);
    w.git.set(slug, pr(PrState::Merged));
    run_tick(w);
    w.store.task(task.id).unwrap()
}

fn reported(w: &World, task: &Task, session: &str) {
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(session),
            "report",
            &serde_json::json!({ "status": "done" }),
        )
        .unwrap();
}

/// Waits until the processes the previous tick ended are gone, then expects the next tick to close `task`.
fn closes_once_its_processes_end(w: &mut World, task: &Task) {
    let session = w.store.session_of(task.id).unwrap().unwrap();
    for process in session.processes() {
        assert!(wait_dead(process.pid), "process {} still runs", process.pid);
    }
    run_tick(w);
    assert_eq!(
        state(w, task),
        TaskState::Closed,
        "closed; removal {:?}, tick errors {:?}",
        w.store.removal_attempts(task.id).unwrap(),
        w.store.open_finding_keys(FindingId::TickError).unwrap()
    );
}

/// Closes a merged task whose grace is over. The worktree is kept, so no folder removal, which a briefly held file
/// can fail on Windows, decides the outcome.
fn close_past_grace(w: &mut World, task: &Task) {
    w.store
        .set_worktree_state(task.id, "kept", Actor::User)
        .unwrap();
    w.limits.merged_grace = 0;
    run_tick(w);
    closes_once_its_processes_end(w, task);
}

#[test]
fn shadow_mode_still_closes_a_merged_task_past_its_grace() {
    let mut w = world();
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
    closes_once_its_processes_end(&mut w, &task);
}

#[test]
fn shadow_mode_writes_a_report_from_the_merged_pull_request_and_closes() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let task = merged(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    let url = w.store.recorded_prs(task.id).unwrap()[0].url.clone();
    w.git
        .set_text(&url, "Add sand\n\nThe body of the pull request");
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing without a worker report"
    );
    assert!(w.store.report_sent(task.id).unwrap(), "a report exists");
    let outputs = w.store.item_outputs(ids[0]).unwrap();
    let written = outputs
        .current
        .iter()
        .find(|output| output.kind == "report")
        .unwrap();
    assert!(
        written.body.contains("The body of the pull request"),
        "{written:?}"
    );
    assert_eq!(written.created_by, "tick", "{written:?}");
}

#[test]
fn a_merged_task_whose_pull_request_cannot_be_read_stays_open_with_a_tick_error() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let task = merged(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    w.git.set_texts_down(true);
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "left open");
    assert!(!w.store.report_sent(task.id).unwrap(), "no report");
    assert_eq!(
        w.store.open_finding_keys(FindingId::TickError).unwrap(),
        ["tick-error:merged-grace-report:demo-sand"],
        "the error stands"
    );
}

#[test]
fn merged_idle_names_the_shadow_stage_only_when_the_stage_does_not_act() {
    use headwork::ops::tick::merged_idle_reason;
    assert_eq!(
        merged_idle_reason(true, None),
        "the close has not run yet",
        "an acting stage"
    );
    assert!(
        merged_idle_reason(false, None).starts_with("shadow:"),
        "a stage in shadow"
    );
    assert_eq!(
        merged_idle_reason(false, Some("no report".to_owned())),
        "no report",
        "a refusal wins"
    );
}

#[test]
fn enforcing_starts_closing_a_merged_task_that_reported() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "no report sent yet");
    reported(&w, &task, &session.id);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
    assert_eq!(told(&w, "demo-sand"), 0, "{:?}", w.host.calls());
}

#[test]
fn a_merged_grace_waits_for_a_running_job() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    let child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(&session.id),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "the job still runs");
    common::end(child);
    run_tick(&mut w);
    assert_ne!(state(&w, &task), TaskState::Merged, "closing once it ended");
}

#[test]
fn a_merged_grace_waits_for_a_leads_close_go() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    assert!(task.shape.is_lead(), "a lead");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Merged,
        "no go from the user yet"
    );
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&session.id),
            "close-go",
            &serde_json::json!({}),
        )
        .unwrap();
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing after the go"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
}

#[test]
fn an_auto_when_clean_lead_closes_after_the_grace_without_a_go_and_is_recorded() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::AutoWhenClean,
            headwork_core::DecidedBy::Judged,
            Actor::User,
        )
        .unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing without a go"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
    assert_eq!(
        w.store.digest_closed().unwrap().len(),
        1,
        "the digest lists it"
    );
}

#[test]
fn an_auto_when_clean_lead_with_a_planned_review_that_never_started_closes_after_the_grace() {
    let mut w = world_extra(
        true,
        "
[leads]
enabled = true
",
    );
    let task = merged(&mut w, "sand");
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::AutoWhenClean,
            headwork_core::DecidedBy::Judged,
            Actor::User,
        )
        .unwrap();
    w.store
        .set_review_plan(
            task.id,
            Some(headwork_core::review::Level::Standard),
            headwork_core::DecidedBy::Judged,
            Actor::User,
        )
        .unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing without a go"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "nothing left to name"
    );
}

#[test]
fn an_auto_when_clean_lead_with_an_open_ask_waits_and_surfaces_as_merged_idle() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    w.store
        .set_task_close(
            task.id,
            headwork_core::CloseMode::AutoWhenClean,
            headwork_core::DecidedBy::Judged,
            Actor::User,
        )
        .unwrap();
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    open_ask(&mut w, &task, &session.id);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "the ask holds it");
    assert_eq!(
        w.store.open_finding_keys(FindingId::MergedIdle).unwrap(),
        ["merged-idle:demo-sand"],
        "the leftover surfaces"
    );
}

#[test]
fn merged_idle_names_the_refusal_and_is_swept_when_the_task_closes() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "no report sent yet");
    assert_eq!(
        w.store.open_finding_keys(FindingId::MergedIdle).unwrap(),
        ["merged-idle:demo-sand"],
        "raised"
    );
    assert!(
        w.store.merged_age_s(task.id).unwrap() < 60,
        "aged from the merge transition"
    );
    reported(&w, &task, &session.id);
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&session.id),
            "close-go",
            &serde_json::json!({}),
        )
        .unwrap();
    run_tick(&mut w);
    assert_ne!(state(&w, &task), TaskState::Merged, "closed");
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "swept once the task left merged"
    );
}

fn age_merge(w: &World, hours: u32) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    let at = format!("strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{hours} hours')");
    let sql = format!(
        "UPDATE events SET at = {at} WHERE type = 'transition' AND json_extract(data, '$.to') = 'merged'"
    );
    db.execute(&sql, []).unwrap();
}

#[test]
fn merged_idle_fires_only_after_the_hour_from_the_merge_and_names_the_refusal() {
    let mut w = world_extra(
        true,
        "
[leads]
enabled = true
",
    );
    let task = merged(&mut w, "sand");
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "merged a moment ago"
    );
    age_merge(&w, 2);
    assert!(
        w.store.merged_age_s(task.id).unwrap() >= 7200,
        "aged from the merge event"
    );
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::MergedIdle).unwrap(),
        ["merged-idle:demo-sand"],
        "two hours after the merge"
    );
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    let detail: String = db
        .query_row(
            "SELECT detail FROM findings WHERE rule = 'merged-idle' AND resolved_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        detail.contains("has not sent its report"),
        "the refusal is named: {detail}"
    );
}

fn merged_idle_why(w: &World) -> String {
    let facts = w.store.digest_findings().unwrap();
    let fact = facts
        .iter()
        .find(|fact| fact.kind == "merged-idle")
        .unwrap();
    fact.why.clone().unwrap()
}

#[test]
fn the_digest_line_of_a_merged_idle_task_with_an_open_ask_says_to_answer_it() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    open_ask(&mut w, &task, &session.id);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    age_merge(&w, 2);
    run_tick(&mut w);
    let why = merged_idle_why(&w);
    assert!(why.starts_with("PR merged 2h ago, not closed ("), "{why}");
    assert!(why.contains("an ask of the task still waits"), "{why}");
    assert!(why.ends_with("to clear: answer the ask"), "{why}");
}

#[test]
fn the_digest_line_of_a_merged_idle_task_with_a_running_job_says_to_stop_or_wait() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    let mut child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(&session.id),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    age_merge(&w, 3);
    run_tick(&mut w);
    let why = merged_idle_why(&w);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(why.starts_with("PR merged 3h ago, not closed ("), "{why}");
    assert!(why.contains("a job of the task still runs"), "{why}");
    assert!(
        why.ends_with("to clear: stop the job or wait for it to end"),
        "{why}"
    );
}

#[test]
fn a_running_job_makes_a_merged_task_unclean() {
    let mut w = world_extra(
        true,
        "
[leads]
enabled = true
",
    );
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let clean = |w: &World| {
        let task = w.store.task(task.id).unwrap();
        headwork::ops::close::is_clean(&w.store, &task, true).unwrap()
    };
    assert!(clean(&w), "no job");
    let mut child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(&session.id),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    assert!(!clean(&w), "a job runs");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_merged_task_is_not_idle_before_its_hour() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "young"
    );
}

#[test]
fn a_merged_grace_waits_for_its_time() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "ten minutes not over");
}

#[test]
fn a_working_task_that_reported_done_is_closed_after_the_grace() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::ReportedDone, Status::Applied)),
        "{:?}",
        rules(&report)
    );
    assert_eq!(state(&w, &task), TaskState::Closing, "closing");
}

#[test]
fn a_working_task_that_reported_done_waits_for_the_grace() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::ReportedDone),
        "{:?}",
        rules(&report)
    );
    assert_eq!(state(&w, &task), TaskState::Working, "ten minutes not over");
}

#[test]
fn a_working_task_whose_report_is_not_done_stays_open() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&session),
            "report",
            &serde_json::json!({ "status": "blocked" }),
        )
        .unwrap();
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "still working");
}

#[test]
fn a_refused_close_of_a_task_that_reported_done_leaves_a_finding() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    reported(&w, &task, &session);
    w.limits.merged_grace = 0;
    let child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(&session),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Working, "the job still runs");
    assert_eq!(
        w.store.open_finding_keys(FindingId::ReportedIdle).unwrap(),
        ["reported-idle:demo-sand"],
        "the refusal stands"
    );
    common::end(child);
    run_tick(&mut w);
    assert_ne!(
        state(&w, &task),
        TaskState::Working,
        "closing once it ended"
    );
    assert!(
        w.store
            .open_finding_keys(FindingId::ReportedIdle)
            .unwrap()
            .is_empty(),
        "the finding cleared"
    );
}

fn closing_with(w: &mut World, slug: &str, launcher: u32) -> Task {
    let task = spawn_task(w, slug);
    start(w, &task, launcher, launcher);
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    w.store.task(task.id).unwrap()
}

#[test]
fn a_closing_task_whose_processes_are_gone_is_finished() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let dir = w.store.worktree_of(task.id).unwrap().unwrap().path;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(!Path::new(&dir).exists(), "worktree removed");
}

#[test]
fn asecond_finisher_leaves_a_claimed_close_alone() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let folder = w.home.root().join("closing");
    std::fs::create_dir_all(&folder).unwrap();
    let claim = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(format!("{}.lock", task.id)))
        .unwrap();
    claim.try_lock().unwrap();
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Closing,
        "another finisher holds the close"
    );
    assert_eq!(count(&w, "close-claimed"), 1, "logged");
    drop(claim);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Closed,
        "closed once the claim is free"
    );
}

#[test]
fn shadow_mode_still_ends_a_lingering_process_of_a_closing_task() {
    let mut w = world();
    w.limits.closing_grace = 0;
    let child = sleeper();
    let pid = child.id();
    let task = closing_with(&mut w, "sand", pid);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::LeftoverProcess, Status::Applied)],
        "ended"
    );
    assert!(wait_dead(pid), "the sleeper is gone");
    common::reap(child);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
}

#[test]
fn enforcing_ends_a_lingering_process_of_a_closing_task_then_closes_it() {
    let mut w = world_with(true);
    w.limits.closing_grace = 0;
    let child = sleeper();
    let pid = child.id();
    let task = closing_with(&mut w, "sand", pid);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::LeftoverProcess, Status::Applied)],
        "ended"
    );
    assert!(wait_dead(pid), "the sleeper is gone");
    common::reap(child);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Closed,
        "closed on the next tick"
    );
}

#[test]
fn a_young_closing_task_keeps_its_launcher_a_moment() {
    let mut w = world_with(true);
    let mut child = sleeper();
    closing_with(&mut w, "sand", child.id());
    run_tick(&mut w);
    assert!(is_alive(child.id()).unwrap(), "inside the hand-off grace");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn only_enforcement_starts_closing_dropped_tasks() {
    for enforce in [false, true] {
        let mut w = world_with(enforce);
        let task = spawn_task(&mut w, "sand");
        w.store
            .transition(task.id, &Trigger::Drop, Actor::User)
            .unwrap();
        run_tick(&mut w);
        let after = state(&w, &task);
        let expected = if enforce {
            TaskState::Closed
        } else {
            TaskState::Dropped
        };
        assert_eq!(after, expected, "enforce {enforce}");
    }
}

fn dirty_closing(w: &mut World, slug: &str) -> (Task, PathBuf) {
    let task = closing_with(w, slug, FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    std::fs::write(dir.join("scratch.txt"), "unsaved").unwrap();
    (task, dir)
}

fn legacy_ask(w: &mut World, task: &Task) {
    w.store
        .open_topic_ask(
            task.id,
            "worktree",
            "worktree could not be removed: boom; keep or delete?",
            &[KEEP_WORKTREE.to_owned(), DELETE_WORKTREE.to_owned()],
            Actor::Tick,
        )
        .unwrap();
}

fn dirty_closing_asked(w: &mut World, slug: &str) -> (Task, PathBuf) {
    let (task, dir) = dirty_closing(w, slug);
    legacy_ask(w, &task);
    (task, dir)
}

fn dropped_dirty_asked(w: &mut World, slug: &str) -> (Task, PathBuf) {
    let (task, dir) = dropped_dirty(w, slug);
    legacy_ask(w, &task);
    (task, dir)
}

fn tag_exists(w: &World, task: &Task, prefix: &str) -> bool {
    let main = w.dir.path().join("demo");
    let tags = git(&main, &["tag", "--list", &format!("{prefix}*")]);
    tags.lines().any(|t| t.contains(task.slug().as_str()))
}

fn forgotten_folder(w: &mut World, files: &[(&str, &str)]) -> (Task, PathBuf) {
    let task = closing_with(w, "sand", FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    let main = w.dir.path().join("demo");
    git(
        &main,
        &["worktree", "remove", "--force", dir.to_str().unwrap()],
    );
    std::fs::create_dir(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    (task, dir)
}

fn worktree_state(w: &World, task: &Task) -> String {
    w.store.worktree_of(task.id).unwrap().unwrap().state
}

#[test]
fn a_lone_git_file_with_a_dead_target_counts_as_empty() {
    let mut w = world();
    let (task, dir) = forgotten_folder(&mut w, &[(".git", "gitdir: ../nowhere/worktrees/sand\n")]);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(!dir.exists(), "deleted");
    assert_eq!(worktree_state(&w, &task), "removed", "removed");
}

#[test]
fn a_lone_git_file_with_a_live_target_stays() {
    let mut w = world();
    let (task, dir) = forgotten_folder(&mut w, &[(".git", "gitdir: ../demo/.git\n")]);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(dir.join(".git").exists(), "another repository's link stays");
    assert_eq!(worktree_state(&w, &task), "kept", "kept");
}

#[test]
fn a_forgotten_folder_with_files_is_kept_and_the_task_closes() {
    let mut w = world();
    let (task, dir) = forgotten_folder(
        &mut w,
        &[(".git", "gitdir: ../nowhere\n"), ("notes.txt", "mine")],
    );
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(dir.join(".git").exists(), "untouched");
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
        "mine",
        "untouched"
    );
    assert_eq!(worktree_state(&w, &task), "kept", "kept");
    assert_eq!(count(&w, "worktree-kept"), 1, "one finding");
}

#[test]
fn an_old_refusal_does_not_hold_back_a_dead_link() {
    let mut w = world();
    let (task, dir) = forgotten_folder(&mut w, &[(".git", "gitdir: ../nowhere\n")]);
    seed_lasting_failures(&mut w, &task);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(!dir.exists(), "deleted");
}

#[cfg(windows)]
mod half_removed {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::{Duration, SystemTime};

    use super::*;

    const SHARE_READ: u32 = 1;

    fn closing_with_files() -> (World, Task, PathBuf) {
        closing_with_files_in(world())
    }

    fn closing_with_files_in(mut w: World) -> (World, Task, PathBuf) {
        let main = w.dir.path().join("demo");
        for (name, text) in [
            (".gitignore", "o.bin\n"),
            ("a.txt", "a"),
            ("m.txt", "m"),
            ("src/lib.rs", "lib"),
            ("z.txt", "z"),
        ] {
            std::fs::create_dir_all(main.join(name).parent().unwrap()).unwrap();
            std::fs::write(main.join(name), text).unwrap();
        }
        git(&main, &["add", "."]);
        git(&main, &["commit", "-q", "-m", "files"]);
        let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
        let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
        std::fs::write(dir.join("o.bin"), "built").unwrap();
        for name in [
            ".git",
            ".gitignore",
            "a.txt",
            "m.txt",
            "src/lib.rs",
            "z.txt",
            "o.bin",
        ] {
            set_modified(
                &dir.join(name),
                SystemTime::now() - Duration::from_secs(3600),
            );
        }
        (w, task, dir)
    }

    fn set_modified(file: &Path, at: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn tick_while_holding(w: &mut World, task: &Task, held: &Path) {
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(held)
            .unwrap();
        run_tick(w);
        drop(handle);
        assert_eq!(state(w, task), TaskState::Closing, "still closing");
        assert!(held.exists(), "the held file stays");
        let error = w
            .store
            .removal_attempts(task.id)
            .unwrap()
            .last_error
            .unwrap();
        assert!(error.contains("halfway"), "{error}");
    }

    fn end_the_backoff(w: &World) {
        rusqlite::Connection::open(w.home.store_path())
            .unwrap()
            .execute(
                "UPDATE worktrees SET removal_last_at = removal_last_at - 61",
                [],
            )
            .unwrap();
    }

    fn a_held_file_only_delays_the_close(name: &str) {
        let (mut w, task, dir) = closing_with_files();
        tick_while_holding(&mut w, &task, &dir.join(name));
        end_the_backoff(&w);
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Closed, "closed");
        assert!(!dir.exists(), "deleted");
        assert_eq!(worktree_state(&w, &task), "removed", "removed");
    }

    #[test]
    fn a_held_git_link_only_delays_the_close() {
        a_held_file_only_delays_the_close(".git");
    }

    #[test]
    fn a_held_tracked_file_only_delays_the_close() {
        a_held_file_only_delays_the_close("m.txt");
    }

    #[test]
    fn a_held_ignored_file_only_delays_the_close() {
        a_held_file_only_delays_the_close("o.bin");
    }

    fn assert_saved_work_is_kept(w: &mut World, task: &Task, saved: &Path) {
        run_tick(w);
        assert_eq!(state(w, task), TaskState::Closed, "closed");
        assert_eq!(
            std::fs::read_to_string(saved).unwrap(),
            "saved since",
            "not deleted"
        );
        assert_eq!(worktree_state(w, task), "kept", "kept");
    }

    #[test]
    fn a_file_changed_in_a_subfolder_after_the_failed_try_is_not_deleted() {
        let (mut w, task, dir) = closing_with_files();
        tick_while_holding(&mut w, &task, &dir.join("m.txt"));
        end_the_backoff(&w);
        let saved = dir.join("src/lib.rs");
        std::fs::write(&saved, "saved since").unwrap();
        assert_saved_work_is_kept(&mut w, &task, &saved);
    }

    #[test]
    fn a_file_saved_while_the_failed_try_ran_is_not_deleted() {
        let (mut w, task, dir) = closing_with_files();
        let held = dir.join("m.txt");
        tick_while_holding(&mut w, &task, &held);
        end_the_backoff(&w);
        let last_try = w.store.removal_attempts(task.id).unwrap().last_at.unwrap();
        std::fs::write(&held, "saved since").unwrap();
        set_modified(
            &held,
            SystemTime::UNIX_EPOCH + Duration::from_millis(last_try * 1000 + 500),
        );
        assert_saved_work_is_kept(&mut w, &task, &held);
    }

    #[test]
    fn a_held_file_after_a_failed_remove_script_only_delays_the_close() {
        let mut w = world();
        let text = w.config_text.replace(
            "worktree_remove = \"builtin\"",
            "worktree_remove = \"echo not merged >&2; exit 1\"",
        );
        w.config.projects = Config::parse_tuned(&text, "test").unwrap().projects;
        let (mut w, task, dir) = closing_with_files_in(w);
        tick_while_holding(&mut w, &task, &dir.join("m.txt"));
        end_the_backoff(&w);
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Closed, "closed");
        assert!(!dir.exists(), "deleted");
        assert_eq!(worktree_state(&w, &task), "removed", "removed");
    }

    #[test]
    fn a_held_dead_link_backs_off() {
        let mut w = world();
        let (task, dir) = forgotten_folder(&mut w, &[(".git", "gitdir: ../nowhere\n")]);
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(dir.join(".git"))
            .unwrap();
        run_tick(&mut w);
        run_tick(&mut w);
        drop(handle);
        assert_eq!(count(&w, "worktree-refused"), 1, "no second try at once");
        assert_eq!(state(&w, &task), TaskState::Closing, "still closing");
        end_the_backoff(&w);
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Closed, "closed");
        assert!(!dir.exists(), "deleted");
    }
}

fn seed_lasting_failures(w: &mut World, task: &Task) {
    w.store
        .record_removal_failure(task.id, "fatal: 'x' has changes: lasting", Actor::Tick)
        .unwrap();
}

#[test]
fn a_merged_clean_worktree_is_deleted_without_an_ask() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    seed_lasting_failures(&mut w, &task);
    run_tick(&mut w);
    assert!(!dir.exists(), "deleted");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(
        w.store.topic_ask(task.id, "worktree").unwrap().is_none(),
        "no ask"
    );
    assert!(!tag_exists(&w, &task, "backup/"), "nothing to back up");
}

#[test]
fn a_dirty_worktree_is_kept_with_a_backup_tag_and_a_finding() {
    let mut w = world();
    let (task, dir) = dirty_closing(&mut w, "sand");
    run_tick(&mut w);
    assert!(dir.exists(), "never deleted");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(
        w.store.topic_ask(task.id, "worktree").unwrap().is_none(),
        "no ask"
    );
    assert!(tag_exists(&w, &task, "backup/"), "backup tag");
    assert_eq!(count(&w, "worktree-kept"), 1, "recorded once");
    assert_eq!(
        w.store.worktree_of(task.id).unwrap().unwrap().state,
        "kept",
        "kept"
    );
    assert!(kept_finding(&w).is_some(), "a finding");
    run_tick(&mut w);
    assert_eq!(count(&w, "worktree-kept"), 1, "not again");
    assert!(!dir.exists(), "the next pass saves and removes it");
    assert!(tag_exists(&w, &task, "backup/sand-work"), "saved");
    assert!(kept_finding(&w).is_none(), "the finding cleared");
}

fn kept_finding(w: &World) -> Option<String> {
    w.store.finding_detail("worktree-kept:demo-sand").unwrap()
}

/// A closed task whose worktree a pass just kept, with a file too large to save, so every try leaves it.
fn kept_for_good(w: &mut World) -> (Task, PathBuf) {
    let (task, dir) = dirty_closing(w, "sand");
    std::fs::File::create(dir.join("big.dat"))
        .unwrap()
        .set_len(headwork_core::kept::SAVE_LIMIT_BYTES + 1)
        .unwrap();
    run_tick(w);
    assert_eq!(worktree_state(w, &task), "kept", "kept");
    (task, dir)
}

fn a_day_later(w: &World) {
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE worktrees SET removal_last_at = removal_last_at - 86400",
            [],
        )
        .unwrap();
}

#[test]
fn a_folder_that_stays_is_tried_once_a_day_and_told_once() {
    let mut w = world();
    let (_task, dir) = kept_for_good(&mut w);
    assert_eq!(
        told(&w, "could not remove the worktree"),
        0,
        "not tried yet"
    );
    let raised = count(&w, "finding");
    for _ in 0..3 {
        run_tick(&mut w);
    }
    assert_eq!(count(&w, "kept-worktree-left"), 1, "one try a day");
    let detail = kept_finding(&w).unwrap();
    assert!(detail.contains("big.dat"), "names the file: {detail}");
    assert_eq!(told(&w, "could not remove the worktree"), 1, "told once");
    a_day_later(&w);
    run_tick(&mut w);
    assert_eq!(count(&w, "kept-worktree-left"), 2, "tried again");
    assert_eq!(
        told(&w, "could not remove the worktree"),
        1,
        "not told again"
    );
    assert_eq!(count(&w, "finding"), raised, "never closed and reopened");
    assert!(dir.join("big.dat").exists(), "nothing deleted");
}

#[test]
fn a_folder_removed_by_hand_clears_its_finding_within_the_day() {
    let mut w = world();
    let (task, dir) = kept_for_good(&mut w);
    run_tick(&mut w);
    assert!(kept_finding(&w).is_some(), "stands");
    std::fs::remove_dir_all(&dir).unwrap();
    run_tick(&mut w);
    assert!(kept_finding(&w).is_none(), "cleared");
    assert_eq!(worktree_state(&w, &task), "removed", "recorded");
}

#[test]
fn a_missing_folder_that_cannot_be_recorded_removed_is_tried_once_a_day() {
    let mut w = world();
    let (_task, dir) = kept_for_good(&mut w);
    let main = w.dir.path().join("demo");
    git(&main, &["worktree", "lock", dir.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
    for _ in 0..3 {
        run_tick(&mut w);
    }
    assert_eq!(count(&w, "kept-worktree-left"), 1, "one try a day");
    assert!(kept_finding(&w).is_some(), "the finding stands");
}

#[test]
fn a_kept_worktree_without_a_finding_gets_one() {
    let mut w = world();
    let (task, _dir) = kept_for_good(&mut w);
    run_tick(&mut w);
    w.store
        .resolve_findings(FindingId::WorktreeRefused, &[], Actor::User)
        .unwrap();
    assert!(kept_finding(&w).is_none(), "as older builds left it");
    run_tick(&mut w);
    let detail = kept_finding(&w).unwrap();
    assert!(detail.contains("big.dat"), "with the last reason: {detail}");
    assert_eq!(worktree_state(&w, &task), "kept", "kept");
}

#[test]
fn an_unmerged_worktree_is_kept_with_a_backup_tag_and_a_finding() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    std::fs::write(dir.join("work.txt"), "work").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-m", "work"]);
    seed_lasting_failures(&mut w, &task);
    run_tick(&mut w);
    assert!(dir.exists(), "never deleted");
    assert!(
        w.store.topic_ask(task.id, "worktree").unwrap().is_none(),
        "no ask"
    );
    assert!(tag_exists(&w, &task, "backup/"), "backup tag");
    assert_eq!(count(&w, "worktree-kept"), 1, "finding recorded");
}

#[test]
fn a_worktree_holding_work_is_kept_at_once_and_is_not_retried() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    std::fs::write(dir.join("scratch.txt"), "unsaved").unwrap();
    run_tick(&mut w);
    assert_eq!(count(&w, "worktree-refused"), 1, "one refusal");
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(count(&w, "worktree-refused"), 1, "no second attempt");
    assert!(
        w.store.topic_ask(task.id, "worktree").unwrap().is_none(),
        "no ask"
    );
    assert!(tag_exists(&w, &task, "backup/sand-work"), "saved first");
    assert!(!dir.exists(), "then removed");
}

#[test]
fn a_transient_removal_failure_backs_off_without_asking() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    w.store
        .record_removal_failure(
            task.id,
            "error: failed to delete 'sand': Permission denied",
            Actor::Tick,
        )
        .unwrap();
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(
        count(&w, "worktree-refused"),
        1,
        "no attempt inside the first minute, only the seeded refusal"
    );
    assert!(
        w.store.topic_ask(task.id, "worktree").unwrap().is_none(),
        "a transient failure does not ask yet"
    );
    assert!(dir.exists(), "nothing deleted");
}

#[test]
fn answering_delete_to_an_older_ask_removes_the_dirty_worktree_and_closes() {
    let mut w = world();
    let (task, dir) = dirty_closing_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = w.store.topic_ask(task.id, "worktree").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, DELETE_WORKTREE, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert!(!dir.exists(), "deleted");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert_eq!(
        w.store.removal_attempts(task.id).unwrap().failures,
        0,
        "the answer cleared the failures"
    );
}

#[test]
fn a_failed_delete_keeps_the_worktree_with_a_finding_instead_of_asking_again() {
    let mut w = world();
    let (task, dir) = dirty_closing_asked(&mut w, "sand");
    let ask = w.store.topic_ask(task.id, "worktree").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, DELETE_WORKTREE, Actor::User)
        .unwrap();
    w.store.set_ask_topic(ask.id, "worktree-handled").unwrap();
    w.store
        .record_removal_failure(task.id, "boom", Actor::Tick)
        .unwrap();
    let opened = count(&w, "ask-opened");
    run_tick(&mut w);
    assert!(dir.exists(), "kept");
    run_tick(&mut w);
    assert_eq!(count(&w, "ask-opened"), opened, "no new ask");
    assert!(!dir.exists(), "the next pass saves and removes it");
    assert_eq!(count(&w, "worktree-kept"), 1, "one finding");
}

#[test]
fn answering_keep_to_an_older_ask_keeps_the_worktree_and_closes() {
    let mut w = world();
    let (task, dir) = dirty_closing_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = w.store.topic_ask(task.id, "worktree").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, KEEP_WORKTREE, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert!(dir.exists(), "kept");
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    run_tick(&mut w);
    assert!(dir.join("scratch.txt").exists(), "still kept");
    let detail = kept_finding(&w).unwrap();
    assert!(detail.contains("answered Keep"), "says why: {detail}");
    assert_eq!(told(&w, "could not remove the worktree"), 0, "not told");
    std::fs::remove_dir_all(&dir).unwrap();
    run_tick(&mut w);
    assert!(kept_finding(&w).is_none(), "cleared once it is gone");
    assert_eq!(worktree_state(&w, &task), "removed", "recorded");
}

fn notified(w: &World, needle: &str) -> bool {
    w.host
        .calls()
        .iter()
        .any(|c| c.starts_with("notify") && c.contains(needle))
}

#[test]
fn low_disk_space_warns_once_and_clears_when_space_returns() {
    let mut w = world();
    let claude = w.home.expand("~/.claude");
    let watched = [w.dir.path().to_path_buf(), claude.clone()]
        .into_iter()
        .filter(|p| p.exists())
        .collect::<Vec<_>>();
    let volumes = watched
        .iter()
        .map(|p| volume_of(p))
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    w.disks.set(w.dir.path(), 10 * GIB);
    w.disks.set(&claude, 10 * GIB);
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::DiskWarn, Status::Standing)),
        "{:?}",
        report.lines
    );
    assert!(!report.queue_paused, "a warning keeps the queue running");
    assert!(notified(&w, "GB left"), "{:?}", w.host.calls());
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), volumes, "logged once per volume");
    w.disks.set(w.dir.path(), 100 * GIB);
    w.disks.set(&claude, 100 * GIB);
    run_tick(&mut w);
    assert_eq!(count(&w, "finding-cleared"), volumes, "cleared per volume");
}

#[test]
fn a_nearly_full_disk_pauses_the_queue() {
    let mut w = world_with(false);
    let first = spawn_in_main(&mut w, "first");
    let second = spawn_in_main(&mut w, "second");
    assert_eq!(
        second.state,
        TaskState::Queued,
        "the main checkout is taken"
    );
    w.store
        .transition(first.id, &Trigger::LaunchFailed, Actor::User)
        .unwrap();
    w.disks.set(w.dir.path(), GIB);
    w.disks.set(&w.home.expand("~/.claude"), GIB);
    let report = run_tick(&mut w);
    assert!(report.queue_paused, "paused");
    assert!(report.started.is_empty(), "nothing started");
    assert_eq!(state(&w, &second), TaskState::Queued, "still queued");
    assert!(
        rules(&report).contains(&(FindingId::DiskStop, Status::Standing)),
        "{:?}",
        report.lines
    );
    w.disks.set(w.dir.path(), 100 * GIB);
    w.disks.set(&w.home.expand("~/.claude"), 100 * GIB);
    let report = run_tick(&mut w);
    assert_eq!(report.started.len(), 1, "started once the disk has room");
}

#[test]
fn an_unreadable_volume_is_a_finding_not_a_failure() {
    let mut w = world();
    w.disks = FakeDisks::new();
    let report = run_tick(&mut w);
    assert!(
        rules(&report)
            .iter()
            .all(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        report.lines
    );
    assert!(!report.lines.is_empty(), "reported");
}

fn age_findings(w: &World, hours: u32) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute(
        &format!(
            "UPDATE findings SET first_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{hours} hours')"
        ),
        [],
    )
    .unwrap();
}

fn told(w: &World, needle: &str) -> usize {
    w.host
        .calls()
        .iter()
        .filter(|c| c.starts_with("notify") && c.contains(needle))
        .count()
}

fn low_disk_world(extra: &str) -> World {
    let w = world_extra(true, extra);
    w.disks.set(w.home.root(), 10 * GIB);
    w
}

#[test]
fn a_standing_finding_is_told_again_after_the_retell_hours() {
    let mut w = low_disk_world("");
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(told(&w, "GB left"), 1, "told once at first");
    age_findings(&w, 5);
    run_tick(&mut w);
    assert_eq!(
        told(&w, "GB left"),
        1,
        "five hours is inside the default six"
    );
    age_findings(&w, 7);
    run_tick(&mut w);
    assert_eq!(told(&w, "GB left"), 2, "told again after seven hours");
    assert!(notified(&w, "Still open: Disk"), "{:?}", w.host.calls());
    run_tick(&mut w);
    assert_eq!(told(&w, "GB left"), 2, "then quiet for another stretch");
    assert_eq!(count(&w, "finding-told"), 1, "logged");
}

#[test]
fn a_retell_the_host_cannot_run_for_is_not_recorded_as_told() {
    let mut w = low_disk_world("");
    run_tick(&mut w);
    age_findings(&w, 7);
    w.host.set_unrunnable(true);
    run_tick(&mut w);
    assert_eq!(count(&w, "finding-told"), 0, "nobody was told");
    w.host.set_unrunnable(false);
    run_tick(&mut w);
    assert_eq!(count(&w, "finding-told"), 1, "told once the host runs");
}

#[test]
fn the_retell_hours_follow_the_kind_and_zero_tells_once() {
    let mut w = low_disk_world(
        "
[watch]
retell_after_h = 6
[watch.retell_after_h_by_rule]
disk-warn = 1
",
    );
    run_tick(&mut w);
    age_findings(&w, 2);
    run_tick(&mut w);
    assert_eq!(told(&w, "GB left"), 2, "this kind is told after one hour");

    let mut never = low_disk_world(
        "
[watch]
retell_after_h = 0
",
    );
    run_tick(&mut never);
    age_findings(&never, 100);
    run_tick(&mut never);
    assert_eq!(told(&never, "GB left"), 1, "0 tells once");
}

#[test]
fn board_and_status_show_the_open_findings() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.store
        .raise_finding(
            "stray-tab:demo-sand",
            FindingId::StrayTab,
            Some(task.id),
            &serde_json::json!({}),
            Actor::Tick,
        )
        .unwrap();
    age_findings(&w, 3);
    let board = w.store.board(false).unwrap();
    assert_eq!(board.findings.len(), 1, "{:?}", board.findings);
    assert_eq!(board.findings[0].rule, "stray-tab");
    assert_eq!(board.findings[0].task.as_deref(), Some("demo-sand"));
    let lines = headwork::ops::status::lines(
        &w.store,
        &board,
        &headwork_core::usage::UsageConfig::default(),
    )
    .unwrap();
    assert_eq!(lines[0].findings, ["stray-tab (open 3h)"], "{lines:?}");
    assert!(
        lines[0].line.contains("open findings: stray-tab"),
        "{}",
        lines[0].line
    );
}

fn stuck_surface(w: &World, session: &str) -> SurfaceId {
    let (row, _) = w.store.session(session).unwrap().unwrap();
    SurfaceId(row.host_surface.unwrap())
}

fn idle_marked(w: &World, session: &str) -> bool {
    w.store.session_idle_marked(session).unwrap()
}

fn live_and_waiting(w: &World) -> (u32, u32) {
    let board = w.store.board(false).unwrap();
    (board.live_workers, board.waiting_workers)
}

#[test]
fn many_live_sessions_raise_a_standing_finding_that_clears_and_refuses_nothing() {
    let mut w = world_extra(
        false,
        "
[watch]
many_sessions = 1
",
    );
    let (first, _) = working(&mut w, "sand");
    let quiet = run_tick(&mut w);
    assert!(
        !rules(&quiet).contains(&(FindingId::ManySessions, Status::Standing)),
        "one session is not many"
    );
    working(&mut w, "snow");
    let busy = run_tick(&mut w);
    assert!(
        rules(&busy).contains(&(FindingId::ManySessions, Status::Standing)),
        "{:?}",
        busy.lines
    );
    assert_eq!(count(&w, "tick-error"), 0, "no stage failed");
    w.store.end_task_sessions(first.id, Actor::Tick).unwrap();
    let after = run_tick(&mut w);
    assert!(
        !rules(&after).contains(&(FindingId::ManySessions, Status::Standing)),
        "back under the limit"
    );
}

fn stuck_word(report: &TickReport, task: &str) -> String {
    let line = report
        .lines
        .iter()
        .find(|line| line.rule == FindingId::Stuck && line.task.as_deref() == Some(task))
        .unwrap();
    let detail: serde_json::Value = serde_json::from_str(&line.detail).unwrap();
    detail["word"].as_str().unwrap().to_owned()
}

fn set_review_state(w: &World, state: &str) {
    let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
    db.execute("UPDATE reviews SET state = ?1", [state])
        .unwrap();
}

fn make_keep(w: &World, task: &Task) {
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute("UPDATE tasks SET keep = 1 WHERE id = ?1", [task.id.0])
        .unwrap();
}

#[test]
fn a_keep_task_stays_merged_without_a_merged_idle_finding() {
    let mut w = world_extra(true, "\n[leads]\nenabled = true\n");
    let task = merged(&mut w, "sand");
    make_keep(&w, &task);
    w.limits.merged_grace = 0;
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged);
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "no merged-idle finding"
    );
}

#[test]
fn a_pane_that_cannot_be_read_does_not_stop_the_rest_of_the_tick() {
    let mut w = world();
    let (bad, bad_session) = working(&mut w, "sand");
    let (good, good_session) = working(&mut w, "snow");
    w.host.fail_screen(&trust_surface(&w, &bad));
    later(&w, 21);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [
            (FindingId::TickError, Status::Standing),
            (FindingId::Stuck, Status::Standing)
        ],
        "{:?}",
        report.lines
    );
    assert_eq!(
        report.lines[0].task.as_deref(),
        Some(bad.name.to_string().as_str())
    );
    assert!(
        w.store.screen_sample(&good_session).unwrap().is_some(),
        "the next pane was still looked at"
    );
    assert!(
        w.store.screen_sample(&bad_session).unwrap().is_none(),
        "the unreadable one was not"
    );
    assert!(
        w.store.last_tick_age_s().unwrap().is_some(),
        "the tick was recorded"
    );
    assert_eq!(state(&w, &good), TaskState::Working, "still working");
}

#[test]
fn a_stage_that_fails_is_recorded_and_the_later_stages_still_run() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    w.host.fail_screen(&trust_surface(&w, &task));
    let report = run_tick(&mut w);
    assert!(
        rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        report.lines
    );
    assert!(
        w.store.last_tick_age_s().unwrap().is_some(),
        "the tick was recorded"
    );
}

#[test]
fn a_session_that_moved_recently_is_not_stuck() {
    let mut w = world();
    working(&mut w, "sand");
    run_tick(&mut w);
    assert!(run_tick(&mut w).lines.is_empty(), "within the limit");
}

fn open_ask(w: &mut World, task: &Task, session: &str) {
    w.store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session.to_owned()),
                kind: headwork_core::AskKind::Question,
                question: "Which one?".to_owned(),
                options: vec!["A".to_owned(), "B".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
}

#[test]
fn an_ask_that_waits_too_long_is_announced_again() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    open_ask(&mut w, &task, &session);
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), 0, "young asks are left alone");
    w.limits.ask_remind = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::AskStale, Status::Applied)],
        "reminded"
    );
    assert!(notified(&w, "Which one?"), "{:?}", w.host.calls());
}

#[test]
fn closing_a_task_retires_the_asks_it_left_waiting() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let session = w.store.session_of(task.id).unwrap().unwrap().id;
    open_ask(&mut w, &task, &session);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert!(
        !w.store.has_waiting_ask(task.id).unwrap(),
        "no ask of a closed task waits on the user"
    );
}

#[test]
fn an_ask_left_on_a_closed_task_is_retired_and_never_announced() {
    let mut w = world();
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    let session = w.store.session_of(task.id).unwrap().unwrap().id;
    open_ask(&mut w, &task, &session);
    w.limits.ask_remind = 0;
    run_tick(&mut w);
    assert!(
        !w.store.has_waiting_ask(task.id).unwrap(),
        "the leftover ask is retired"
    );
    assert!(!notified(&w, "Which one?"), "{:?}", w.host.calls());
}

#[test]
fn a_reminder_is_not_repeated_inside_its_interval() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    open_ask(&mut w, &task, &session);
    w.limits.ask_remind = 0;
    run_tick(&mut w);
    w.limits.ask_remind = 3600;
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), 1, "once");
}

#[test]
fn a_session_on_old_rules_is_reported_until_it_catches_up() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store.observe_rules("edited", Actor::User).unwrap();
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::RulesStale, Status::Standing)],
        "behind the new rules"
    );
    let version = w.store.rules_version().unwrap().version;
    w.store
        .set_rules_seen(&session, Some(task.id), &injection(version))
        .unwrap();
    run_tick(&mut w);
    assert_eq!(count(&w, "finding-cleared"), 1, "caught up");
}

#[test]
fn the_tick_starts_queued_tasks_that_fit() {
    let mut w = world_with(false);
    let first = spawn_in_main(&mut w, "first");
    let second = spawn_in_main(&mut w, "second");
    assert_eq!(second.state, TaskState::Queued, "waiting");
    w.store
        .transition(first.id, &Trigger::LaunchFailed, Actor::User)
        .unwrap();
    let report = run_tick(&mut w);
    assert_eq!(report.started.len(), 1, "started");
    assert_eq!(state(&w, &second), TaskState::Spawning, "spawning");
}

#[test]
fn the_tick_is_recorded() {
    let w = world();
    assert!(!w.store.record_tick().unwrap(), "first tick");
    assert!(w.store.record_tick().unwrap(), "later ticks");
}

impl Drop for World {
    fn drop(&mut self) {
        for child in &mut self.children {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

const TRUST_SCREEN: &str = " Do you trust this folder?\n S:/Code/demo-sand\n > 1. Yes, I trust this folder\n   2. No, exit\n";

fn trust_surface(w: &World, task: &Task) -> SurfaceId {
    let session = w.store.session_of(task.id).unwrap().unwrap();
    SurfaceId(session.host_surface.unwrap())
}

#[test]
fn a_trust_prompt_on_a_starting_pane_becomes_an_ask_and_holds_the_spawn_timeout() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    w.limits.spawn_timeout = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Spawning,
        "held while the user is asked"
    );
    assert_eq!(
        rules(&report),
        [(FindingId::TrustPrompt, Status::Standing)],
        "finding"
    );
    let ask = w.store.topic_ask(task.id, "trust").unwrap().unwrap();
    assert!(ask.state.is_waiting(), "asked");
    assert!(
        notified(&w, "Do you trust this folder"),
        "{:?}",
        w.host.calls()
    );
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("blocked {surface}")) && c.contains("(2 choices)")),
        "blocked state with the dialog's two answers: {:?}",
        w.host.calls()
    );
    run_tick(&mut w);
    assert_eq!(count(&w, "ask-opened"), 1, "asked once");
    assert_eq!(count(&w, "finding"), 1, "reported once");
    w.host.set_screen(&surface, " Welcome to Claude Code\n > ");
    run_tick(&mut w);
    assert!(
        w.store.topic_ask(task.id, "trust").unwrap().is_none(),
        "the ask is retired"
    );
    assert_eq!(count(&w, "ask-superseded"), 1, "superseded");
    assert_eq!(count(&w, "finding-cleared"), 1, "finding cleared");
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c == &format!("unblocked {surface}")),
        "blocked state cleared: {:?}",
        w.host.calls()
    );
    assert_eq!(
        count(&w, "launch-retry"),
        1,
        "the spawn timeout applies again"
    );
}

#[test]
fn a_trust_prompt_after_the_launcher_started_claude_is_seen_too() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store
        .session_launched(
            &session.id,
            std::process::id(),
            std::process::id(),
            "process-group",
        )
        .unwrap();
    let surface = trust_surface(&w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::TrustPrompt, Status::Standing)],
        "a launched session whose task still spawns can wait at the dialog"
    );
    w.store
        .transition(
            task.id,
            &Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    run_tick(&mut w);
    assert!(
        w.store.topic_ask(task.id, "trust").unwrap().is_none(),
        "answered in the pane: the session started, so the ask is retired"
    );
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c == &format!("unblocked {surface}")),
        "blocked state cleared: {:?}",
        w.host.calls()
    );
}

#[test]
fn an_answered_trust_ask_presses_the_dialogs_yes() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    run_tick(&mut w);
    let ask = w.store.topic_ask(task.id, "trust").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, TRUST_FOLDER, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert!(
        w.host
            .calls()
            .iter()
            .any(|c| c == &format!("send-key {surface} Char('1')")),
        "{:?}",
        w.host.calls()
    );
    assert!(
        w.store.topic_ask(task.id, "trust").unwrap().is_none(),
        "handled once"
    );
}

fn shown_at(w: &World, surface: &SurfaceId) -> Vec<SidebarStatus> {
    w.host
        .shown_states()
        .into_iter()
        .filter(|(at, _)| at == surface)
        .map(|(_, state)| state.status)
        .collect()
}

/// A starting task stopped at the trust dialog, with the sidebar on and its ask open.
fn at_the_trust_dialog(w: &mut World) -> (Task, SurfaceId) {
    w.config.machine.zellij_sidebar = true;
    let task = spawn_task(w, "sand");
    let surface = trust_surface(w, &task);
    w.host.set_screen(&surface, TRUST_SCREEN);
    run_tick(w);
    (task, surface)
}

#[test]
fn a_trust_ask_without_a_session_shows_pending_and_its_answer_the_new_state() {
    let mut w = world();
    let (task, surface) = at_the_trust_dialog(&mut w);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(
        w.store.open_ask_of(&session.id).unwrap(),
        None,
        "the ask is the task's, so only the fallback finds it"
    );
    assert_eq!(shown_at(&w, &surface).last(), Some(&SidebarStatus::Pending));
    let ask = w.store.topic_ask(task.id, "trust").unwrap().unwrap();
    w.store
        .answer_ask(ask.id, TRUST_FOLDER, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert_eq!(shown_at(&w, &surface).last(), Some(&SidebarStatus::Idle));
}

#[test]
fn a_trust_ask_retired_because_the_dialog_is_gone_sends_the_new_state() {
    let mut w = world();
    let (_, surface) = at_the_trust_dialog(&mut w);
    w.host.set_screen(&surface, " Welcome to Claude Code\n > ");
    run_tick(&mut w);
    assert_eq!(shown_at(&w, &surface).last(), Some(&SidebarStatus::Idle));
}

#[test]
fn a_trust_ask_retired_because_the_session_started_sends_running() {
    let mut w = world();
    let (task, surface) = at_the_trust_dialog(&mut w);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store
        .session_launched(
            &session.id,
            std::process::id(),
            std::process::id(),
            "process-group",
        )
        .unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::SessionStarted(SessionFacts {
                session_matches: true,
                launcher_alive: true,
            }),
            Actor::Hook,
        )
        .unwrap();
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&session.id),
            headwork_store::EVENT_PROMPT,
            &serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(shown_at(&w, &surface).last(), Some(&SidebarStatus::Pending));
    run_tick(&mut w);
    assert_eq!(shown_at(&w, &surface).last(), Some(&SidebarStatus::Running));
}

#[test]
fn a_live_session_is_never_read_for_a_trust_prompt() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.host.set_screen(&trust_surface(&w, &task), TRUST_SCREEN);
    let report = run_tick(&mut w);
    assert!(report.lines.is_empty(), "{:?}", report.lines);
    assert!(
        w.store.topic_ask(task.id, "trust").unwrap().is_none(),
        "no ask"
    );
}

macro_rules! env_as {
    ($w:expr, $actor:expr) => {
        Env {
            home: &$w.home,
            config: &$w.config,
            host: &$w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: $actor,
        }
    };
}

fn dropped_dirty(w: &mut World, slug: &str) -> (Task, PathBuf) {
    let task = spawn_task(w, slug);
    start(w, &task, FAKE_PID_BASE, FAKE_PID_BASE);
    w.store
        .transition(task.id, &Trigger::Drop, Actor::User)
        .unwrap();
    w.store
        .transition(task.id, &Trigger::BeginClosing, Actor::User)
        .unwrap();
    let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
    std::fs::write(dir.join("scratch.txt"), "unsaved").unwrap();
    (task, dir)
}

fn worktree_ask(w: &World, task: &Task) -> headwork_store::AskId {
    w.store.topic_ask(task.id, "worktree").unwrap().unwrap().id
}

fn answered_by(w: &World) -> Vec<(Actor, String)> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .iter()
        .filter(|e| e.kind == "ask-answered")
        .map(|e| (e.actor, e.data["answer"].as_str().unwrap().to_owned()))
        .collect()
}

#[test]
fn a_closing_task_whose_session_ended_frees_its_slot_for_the_queue() {
    let mut w = world_with(false);
    let (stuck, _) = dropped_dirty_asked(&mut w, "stuck");
    run_tick(&mut w);
    assert_eq!(
        state(&w, &stuck),
        TaskState::Closing,
        "stuck on its worktree"
    );
    let next = spawn_task(&mut w, "next");
    assert_eq!(
        state(&w, &next),
        TaskState::Spawning,
        "the stuck task's slot is free"
    );
}

#[test]
fn the_user_answers_keep_at_the_cli_and_the_dropped_task_closes() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, dir) = dropped_dirty_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = worktree_ask(&w, &task);
    let env = env_as!(w, Actor::User);
    let report = answer(&mut w.store, &env, ask, "1").unwrap();
    assert_eq!(report.answer, KEEP_WORKTREE, "the whole option");
    let close = report.close.unwrap();
    assert_eq!(close.state, TaskState::Closed, "{close:?}");
    assert!(dir.exists(), "kept on disk");
    assert_eq!(
        answered_by(&w),
        [(Actor::User, KEEP_WORKTREE.to_owned())],
        "recorded with who answered"
    );
    let again = answer(&mut w.store, &env, ask, "1").unwrap_err();
    assert!(again.to_string().contains("no longer waits"), "{again}");
    assert_eq!(
        answered_by(&w).len(),
        1,
        "the second answer recorded and carried out nothing"
    );
}

#[test]
fn a_second_answer_that_loses_the_race_is_refused_with_the_first_answer_and_runs_no_follow_up() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, dir) = dropped_dirty_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = worktree_ask(&w, &task);
    w.store.answer_ask(ask, KEEP_WORKTREE, Actor::User).unwrap();
    let env = env_as!(w, Actor::User);
    let refused = answer(&mut w.store, &env, ask, DELETE_WORKTREE).unwrap_err();
    let text = refused.to_string();
    assert!(text.contains("no longer waits"), "{text}");
    assert!(text.contains(KEEP_WORKTREE), "names the answer: {text}");
    assert!(dir.exists(), "no delete ran");
}

#[test]
fn the_user_passes_on_delete_and_the_worktree_goes() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, dir) = dropped_dirty_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = worktree_ask(&w, &task);
    let env = env_as!(w, Actor::User);
    let report = answer(&mut w.store, &env, ask, DELETE_WORKTREE).unwrap();
    assert_eq!(report.by, Actor::User, "who answered");
    assert_eq!(report.close.unwrap().state, TaskState::Closed, "closed");
    assert!(!dir.exists(), "deleted on the Delete answer");
    assert_eq!(
        answered_by(&w),
        [(Actor::User, DELETE_WORKTREE.to_owned())],
        "recorded"
    );
}

#[test]
fn an_answer_that_names_no_option_or_comes_from_a_worker_changes_nothing() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, dir) = dropped_dirty_asked(&mut w, "sand");
    run_tick(&mut w);
    let ask = worktree_ask(&w, &task);
    let env = env_as!(w, Actor::User);
    for choice in ["Delete", "3", "yes"] {
        let refused = answer(&mut w.store, &env, ask, choice).unwrap_err();
        assert!(
            refused.to_string().contains("none of the options"),
            "{choice}: {refused}"
        );
    }
    let worker = env_as!(w, Actor::Worker);
    assert!(
        answer(&mut w.store, &worker, ask, "2").is_err(),
        "a worker never answers"
    );
    let unknown = answer(&mut w.store, &env, headwork_store::AskId(9999), "1").unwrap_err();
    assert!(unknown.to_string().contains("no ask"), "{unknown}");
    assert!(dir.exists(), "nothing deleted");
    assert_eq!(state(&w, &task), TaskState::Closing, "still closing");
    assert!(answered_by(&w).is_empty(), "no answer recorded");
}

#[test]
fn an_ask_of_a_sessions_own_dialog_is_not_answered_by_id() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let ask = w
        .store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session.id),
                kind: headwork_core::AskKind::Question,
                question: "Ship it?".to_owned(),
                options: vec!["Yes".to_owned(), "No".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap();
    let env = env_as!(w, Actor::User);
    let refused = answer(&mut w.store, &env, ask, "1").unwrap_err();
    assert!(refused.to_string().contains("own dialog"), "{refused}");
}

#[test]
fn force_keeps_the_worktree_of_a_dropped_task_with_no_pull_request() {
    use headwork::ops::close::close_forced;
    let mut w = world();
    let (task, dir) = dropped_dirty_asked(&mut w, "sand");
    run_tick(&mut w);
    let env = env_as!(w, Actor::User);
    let report = close_forced(&mut w.store, &env, &w.git, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(dir.exists(), "kept, never deleted");
    let ask = w.store.topic_ask(task.id, "worktree").unwrap().unwrap();
    assert_eq!(
        ask.state,
        headwork_core::AskState::Superseded,
        "the worktree ask no longer waits"
    );
}

#[test]
fn force_still_refuses_a_task_that_was_not_dropped_and_has_no_pull_request() {
    use headwork::ops::close::close_forced;
    let mut w = world();
    let (task, dir) = dirty_closing_asked(&mut w, "sand");
    run_tick(&mut w);
    let env = env_as!(w, Actor::User);
    let refused = close_forced(&mut w.store, &env, &w.git, task.id, None).unwrap_err();
    assert!(refused.to_string().contains("was not dropped"), "{refused}");
    assert!(dir.exists(), "nothing deleted");
    assert_eq!(state(&w, &task), TaskState::Closing, "still closing");
}

#[test]
fn a_dependency_closed_from_review_counts_merged_once_its_pull_request_merged() {
    let mut w = world();
    let first = spawn_task(&mut w, "first");
    start(&mut w, &first, FAKE_PID_BASE, FAKE_PID_BASE);
    let pr = PrInfo {
        repo: "acme/demo".to_owned(),
        number: 48,
        url: "https://github.com/acme/demo/pull/48".to_owned(),
        state: PrState::Open,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    };
    w.store
        .record_pr(
            first.id,
            &PrSeen {
                repo: &pr.repo,
                number: pr.number,
                url: &pr.url,
                state: "open",
            },
            Actor::Worker,
        )
        .unwrap();
    w.store
        .transition(first.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    let env = env_as!(w, Actor::User);
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("second").unwrap(),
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
        depends_on: Some(first.id),
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let second = spawn_shaped(&mut w.store, &env, &request, w.shape)
        .unwrap()
        .0;
    run_tick(&mut w);
    assert_eq!(
        state(&w, &first),
        TaskState::Closed,
        "closed without merged"
    );
    assert_eq!(
        state(&w, &second),
        TaskState::Queued,
        "its pull request is still open"
    );
    w.git.set(
        "first",
        PrInfo {
            state: PrState::Merged,
            ..pr
        },
    );
    run_tick(&mut w);
    assert_eq!(
        state(&w, &second),
        TaskState::Spawning,
        "the dependency's pull request merged"
    );
}

const LEADS: &str = "\n[leads]\nenabled = true\n";

fn working_part(w: &mut World, lead: &Task, part: &str) -> (Task, String) {
    let new = headwork_store::NewTask {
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
        brief_path: w.brief.display().to_string(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Part { parent: lead.id },
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task = w.store.create_task(&w.config, &new, Actor::Worker).unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    headwork::ops::spawn::pump(&mut w.store, &env).unwrap();
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    let session = start(w, &task, pid, pid);
    (w.store.task(task.id).unwrap(), session)
}

fn surface(w: &World, task: &Task) -> SurfaceId {
    SurfaceId(
        w.store
            .session_of(task.id)
            .unwrap()
            .unwrap()
            .host_surface
            .unwrap(),
    )
}

#[test]
fn a_part_whose_lead_failed_is_reported_orphaned_once() {
    let mut w = world_extra(false, LEADS);
    let lead = spawn_task(&mut w, "plan");
    assert!(lead.shape.is_lead(), "a lead");
    let (part, _) = working_part(&mut w, &lead, "review");
    assert_eq!(state(&w, &part), TaskState::Working, "the part runs");
    let quiet = run_tick(&mut w);
    assert!(
        !rules(&quiet)
            .iter()
            .any(|(rule, _)| *rule == FindingId::OrphanPart),
        "a spawning lead is no orphan maker: {:?}",
        quiet.lines
    );
    overdue_tick(&mut w);
    overdue_tick(&mut w);
    let report = overdue_tick(&mut w);
    assert_eq!(state(&w, &lead), TaskState::Failed, "the lead failed");
    let line = report
        .lines
        .iter()
        .find(|line| line.rule == FindingId::OrphanPart)
        .unwrap();
    assert_eq!(line.task.as_deref(), Some("demo-plan-review"), "the part");
    assert_eq!(line.status, Status::Standing, "reported, not acted on");
    assert_eq!(state(&w, &part), TaskState::Working, "left running");
    let raised = count(&w, "finding");
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), raised, "raised once");
}

#[test]
fn a_part_tab_moved_out_of_its_leads_workspace_is_a_stray_tab_not_a_lost_pane() {
    let mut w = world_extra(false, LEADS);
    let lead = spawn_task(&mut w, "plan");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &lead, pid, pid);
    let (part, _) = working_part(&mut w, &lead, "review");
    let quiet = run_tick(&mut w);
    assert!(quiet.lines.is_empty(), "{:?}", quiet.lines);
    w.host.move_surface(&surface(&w, &part), "elsewhere");
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        [(FindingId::StrayTab, Status::Standing)],
        "{:?}",
        report.lines
    );
    assert_eq!(state(&w, &part), TaskState::Working, "still running");
    assert!(
        !w.host.calls().iter().any(|c| c.starts_with("close-")),
        "nothing closed or moved back: {:?}",
        w.host.calls()
    );
}

const UPDATES_ON: &str = "\n[update]\nenabled = true\nproject = \"demo\"\npoll_min = 15\n";

fn open_updates(w: &World) -> usize {
    w.store
        .open_findings()
        .unwrap()
        .iter()
        .filter(|finding| finding.rule == "update-available")
        .count()
}

fn age_the_poll(w: &World) {
    let mut state = UpdateState::load(&w.home);
    state.last_poll = None;
    state.save(&w.home).unwrap();
}

#[test]
fn a_due_poll_with_a_newer_release_raises_update_available_once_and_installs_nothing() {
    let mut w = world_extra(false, UPDATES_ON);
    w.watch.set("v2026.12.10.1", "v2026.12.20.1");
    let report = run_tick(&mut w);
    let found = report.update.as_ref().unwrap();
    assert!(found.is_new, "told");
    assert_eq!(
        found
            .available
            .map(headwork_core::update::Version::tag)
            .as_deref(),
        Some("v2026.12.20.1"),
        "the newer release"
    );
    assert_eq!(open_updates(&w), 1, "stands");
    assert!(w.updates.started.borrow().is_empty(), "no install started");
    assert_eq!(count(&w, "update-triggered"), 0, "nothing triggered");
    age_the_poll(&w);
    let again = run_tick(&mut w);
    assert!(
        !again.update.unwrap().is_new,
        "the same release is not told again"
    );
    assert_eq!(w.watch.asked.get(), 2, "asked at each poll");
    assert_eq!(open_updates(&w), 1, "one finding");
    w.watch.set("v2026.12.20.1", "v2026.12.20.1");
    age_the_poll(&w);
    let caught_up = run_tick(&mut w);
    assert!(caught_up.update.unwrap().available.is_none(), "up to date");
    assert_eq!(open_updates(&w), 0, "cleared");
    assert!(w.updates.started.borrow().is_empty(), "still no install");
}

#[test]
fn the_poll_is_not_due_right_after_one() {
    let mut w = world_extra(false, UPDATES_ON);
    w.watch.set("v2026.12.10.1", "v2026.12.20.1");
    run_tick(&mut w);
    let report = run_tick(&mut w);
    assert!(report.update.is_none(), "polled just now: not due");
    assert_eq!(w.watch.asked.get(), 1, "asked once");
}

#[test]
fn the_tick_asks_nothing_while_an_update_runs_or_the_reminder_is_off() {
    let mut w = world_extra(false, UPDATES_ON);
    w.watch.set("v2026.12.10.1", "v2026.12.20.1");
    let held = UpdateLock::try_take(&w.home).unwrap().unwrap();
    assert!(run_tick(&mut w).update.is_none(), "an update runs");
    drop(held);
    for extra in [
        "",
        "\n[update]\nenabled = false\nproject = \"demo\"\n",
        "\n[update]\nenabled = true\nproject = \"demo\"\npoll_min = 0\n",
    ] {
        let mut w = world_extra(false, extra);
        assert!(run_tick(&mut w).update.is_none(), "{extra}");
        assert!(w.updates.started.borrow().is_empty(), "{extra}");
        assert_eq!(count(&w, "update-triggered"), 0, "{extra}");
    }
    assert!(
        w.updates.started.borrow().is_empty(),
        "nothing started while locked"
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
fn enforcing_leaves_a_closing_tasks_reused_pids_alone_and_closes_it() {
    let mut w = world_with(true);
    w.limits.closing_grace = 0;
    let mut child = sleeper();
    let task = closing_with(&mut w, "sand", child.id());
    let session = w.store.session_of(task.id).unwrap().unwrap();
    record_reused(&mut w.store, &session.id, child.id(), child.id());
    let report = run_tick(&mut w);
    assert!(
        !rules(&report).contains(&(FindingId::LeftoverProcess, Status::Applied)),
        "nothing of the session runs: {:?}",
        report.lines
    );
    assert_eq!(state(&w, &task), TaskState::Closed, "closed at once");
    assert!(
        is_alive(child.id()).unwrap(),
        "the program holding the pid runs on"
    );
    assert!(count(&w, "pid-reused") >= 1, "logged");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_merged_grace_close_leaves_a_reused_pid_alone() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let pid = session.claude_pid.unwrap();
    let launcher = sleeper();
    let own = headwork_adapters::proc::identify(launcher.id());
    let earlier =
        headwork_adapters::proc::identify(pid).map(|now| headwork_core::process::ProcessIdentity {
            started: now.started - 3600,
            ..now
        });
    w.store
        .session_launched_identified(
            &session.id,
            headwork_store::Launched {
                pid: launcher.id(),
                identity: own.as_ref(),
            },
            headwork_store::Launched {
                pid,
                identity: earlier.as_ref(),
            },
            "job",
        )
        .unwrap();
    w.children.push(launcher);
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing"
    );
    assert!(
        is_alive(pid).unwrap(),
        "the program holding the pid runs on"
    );
    assert!(count(&w, "pid-reused") >= 1, "logged");
}

fn make_migration_check_due(w: &World) {
    rusqlite::Connection::open(w.home.root().join("state.db"))
        .unwrap()
        .execute("UPDATE machine SET migrations_checked_at = NULL", [])
        .unwrap();
}

fn origin_with_note(w: &World) {
    let origin = w.dir.path().join("origin");
    std::fs::create_dir_all(origin.join("migrations")).unwrap();
    git(&origin, &["init", "-q", "-b", "master"]);
    std::fs::write(
        origin.join("migrations/n.toml"),
        "id = \"n\"\ntitle = \"Note\"\ncheck = \"false\"\npull = false\n\n[[step]]\nkind = \"agent\"\nrun = \"true\"\n",
    )
    .unwrap();
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-q", "-m", "note"]);
    let main = w.dir.path().join("demo");
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["fetch", "-q", "origin", "master"]);
}

#[test]
fn a_pending_migration_note_is_a_finding_until_it_is_applied() {
    let mut w = world();
    origin_with_note(&w);
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::MigrationPending, Status::Standing)),
        "{:?}",
        rules(&report)
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::MigrationPending)
            .unwrap(),
        ["migration-pending:demo/n"],
        "raised once"
    );

    let applied = headwork::ops::migrate::apply(
        &mut w.store,
        &w.home,
        &w.config,
        "demo/n",
        &headwork::ops::migrate::ApplyOptions::default(),
        Actor::User,
    )
    .unwrap();
    assert_eq!(applied.exit_code(), 0, "{applied}");

    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::MigrationPending)
            .unwrap()
            .len()
            == 1,
        "the check is not due again, so the applied note stands until the daily check"
    );
    make_migration_check_due(&w);
    let report = run_tick(&mut w);
    assert!(
        !rules(&report).contains(&(FindingId::MigrationPending, Status::Standing)),
        "{:?}",
        rules(&report)
    );
    assert!(
        w.store
            .open_finding_keys(FindingId::MigrationPending)
            .unwrap()
            .is_empty(),
        "cleared"
    );
}

#[test]
fn a_repository_that_cannot_be_read_keeps_its_findings_and_raises_a_tick_error() {
    let mut w = world();
    origin_with_note(&w);
    run_tick(&mut w);
    let main = w.dir.path().join("demo");
    git(&main, &["remote", "set-url", "origin", "/no/such/origin"]);
    git(&main, &["update-ref", "-d", "refs/remotes/origin/master"]);
    let quiet = run_tick(&mut w);
    assert!(
        !rules(&quiet).contains(&(FindingId::TickError, Status::Standing)),
        "a pass that finds no check due fetches nothing: {:?}",
        rules(&quiet)
    );
    assert!(
        quiet.stages.iter().all(|stage| stage.stage != "migrations"),
        "no stage is called migrations"
    );
    make_migration_check_due(&w);
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::TickError, Status::Standing)),
        "{:?}",
        rules(&report)
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::MigrationPending)
            .unwrap(),
        ["migration-pending:demo/n"],
        "the finding of the unreadable repository stays"
    );
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .contains(&"tick-error:migrations:demo".to_owned()),
        "the error names the repository"
    );
}

#[test]
fn a_queued_task_on_a_gone_dependency_is_told_once_and_logged_once() {
    let mut w = world();
    let gone = spawn_task(&mut w, "engine");
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("scene").unwrap(),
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
        depends_on: Some(gone.id),
        permission_mode: PermissionMode::Auto,
        epic: None,
    };
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::User,
    };
    let dependent = spawn_shaped(&mut w.store, &env, &request, w.shape)
        .unwrap()
        .0;
    w.store.drop_task(gone.id, Actor::User).unwrap();

    let first = run_tick(&mut w);
    assert!(
        rules(&first).contains(&(FindingId::DeadDependency, Status::Standing)),
        "{:?}",
        first.lines
    );
    assert!(notified(&w, "never merge"), "{:?}", w.host.calls());
    let board = w.store.board(false).unwrap();
    let entry = board
        .tasks
        .iter()
        .find(|entry| entry.task.id == dependent.id)
        .unwrap();
    assert_eq!(
        entry.dead_dependency.as_deref(),
        Some("demo-engine (dropped)"),
        "board"
    );

    let notices = |w: &World| {
        w.host
            .calls()
            .iter()
            .filter(|c| c.starts_with("notify") && c.contains("never merge"))
            .count()
    };
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(notices(&w), 1, "told once");
    let gone_refusals = w
        .store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .iter()
        .filter(|e| e.kind == "refused" && e.data.to_string().contains("is gone"))
        .count();
    assert_eq!(gone_refusals, 1, "one refusal logged, not one per tick");
    assert_eq!(state(&w, &dependent), TaskState::Queued, "still queued");
}

#[test]
fn the_tick_writes_no_backlog_file_even_where_a_retired_key_names_one() {
    let folder = common::tempdir();
    let file = folder.path().join("backlog.md");
    let slashed = file.display().to_string().replace('\\', "/");
    let mut w = world_extra(false, &format!("\n[backlog]\nfile = \"{slashed}\"\n"));
    let pending = headwork_core::backlog::BacklogDraft::from_line("demo", "Pending item");
    w.store.add_backlog_item(&pending, Actor::User).unwrap();
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        rules(&report)
    );
    assert!(!file.exists(), "the tick exports nothing");
    assert_eq!(count(&w, "backlog-exported"), 0);
}

#[test]
fn the_tick_pushes_the_digest_once_a_day_when_something_waits_on_the_user() {
    let mut w = world_extra(false, "\n[digest]\npush_hour = 0\n");
    run_tick(&mut w);
    assert!(!notified(&w, "Needs you"), "nothing waits");
    let mut draft =
        headwork_core::backlog::BacklogDraft::from_line("demo", "For you: Read the invented note");
    draft.status = headwork_core::backlog::BacklogStatus::Backlog;
    w.store.add_backlog_item(&draft, Actor::User).unwrap();
    run_tick(&mut w);
    assert!(notified(&w, "Needs you"), "{:?}", w.host.calls());
    assert_eq!(count(&w, "digest-pushed"), 1, "logged");
    run_tick(&mut w);
    assert_eq!(count(&w, "digest-pushed"), 1, "once a day");
}

/// An owner without `epoch`, so its age comes from its file's time ([`write_aged`]): a backdated `epoch` before this
/// process started would read as a pid taken over.
fn gate_owner(pid: u32, class: headwork_core::gate::GateClass) -> headwork_core::gate::Owner {
    headwork_core::gate::Owner {
        pid,
        native: true,
        class: Some(class),
        task: "demo-sand".to_owned(),
        task_id: None,
        worktree: "S:/Code/demo/demo-sand".to_owned(),
        command: "cargo test".to_owned(),
        started: "2026-11-26 10:00:00".to_owned(),
        epoch: None,
    }
}

/// Writes an owner file last changed `age_s` seconds ago.
fn write_aged(path: &Path, owner: &headwork_core::gate::Owner, age_s: u64) {
    std::fs::write(path, owner.render()).unwrap();
    let at = std::time::SystemTime::now() - Duration::from_secs(age_s);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn gate_slot(
    w: &World,
    class: &str,
    slot: u32,
    owner: &headwork_core::gate::Owner,
    age_s: u64,
) -> PathBuf {
    let dir = w
        .dir
        .path()
        .join("slots")
        .join(class)
        .join(format!("slot-{slot}"));
    std::fs::create_dir_all(&dir).unwrap();
    write_aged(&dir.join("owner"), owner, age_s);
    dir
}

fn gated_world(extra: &str) -> World {
    let mut w = world_extra(false, extra);
    w.config.gates.dir = Some(
        w.dir
            .path()
            .join("slots")
            .display()
            .to_string()
            .replace('\\', "/"),
    );
    w
}

#[test]
fn a_tick_without_a_slot_folder_reports_nothing_and_creates_none() {
    let mut w = gated_world("");
    let report = run_tick(&mut w);
    assert!(rules(&report).is_empty(), "{report:?}");
    assert!(!w.dir.path().join("slots").exists(), "never created");
}

#[test]
fn the_tick_reaps_a_dead_holder_and_a_dead_waiter_and_logs_each() {
    use headwork_core::gate::GateClass;

    let mut w = gated_world("");
    let child = sleeper();
    let dead = child.id();
    common::end(child);
    let slot = gate_slot(&w, "cpu", 1, &gate_owner(dead, GateClass::Cpu), 5);
    let live = gate_slot(
        &w,
        "cpu",
        2,
        &gate_owner(std::process::id(), GateClass::Cpu),
        5,
    );
    let waiter = w
        .dir
        .path()
        .join("slots")
        .join("gpu")
        .join(format!("wait-{dead}"));
    std::fs::create_dir_all(waiter.parent().unwrap()).unwrap();
    write_aged(&waiter, &gate_owner(dead, GateClass::Gpu), 5);

    run_tick(&mut w);
    assert!(!slot.exists(), "the dead holder's slot is gone");
    assert!(!waiter.exists(), "the dead waiter's file is gone");
    assert!(live.exists(), "a live holder stays");
    let reaped = w
        .store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "gate-reaped")
        .collect::<Vec<_>>();
    assert_eq!(reaped.len(), 2, "{reaped:?}");
    let text = format!("{reaped:?}");
    assert!(
        text.contains("cargo test") && text.contains(&dead.to_string()),
        "{text}"
    );
    run_tick(&mut w);
    assert_eq!(count(&w, "gate-reaped"), 2, "nothing more to reap");
}

#[test]
fn a_cpu_holder_past_the_limit_stands_until_it_ends() {
    use headwork_core::gate::GateClass;

    let mut w = gated_world("");
    w.config.gates.held_long_min = 10;
    let young = gate_slot(
        &w,
        "cpu",
        1,
        &gate_owner(std::process::id(), GateClass::Cpu),
        5 * 60,
    );
    let report = run_tick(&mut w);
    assert!(rules(&report).is_empty(), "under the limit: {report:?}");
    std::fs::remove_dir_all(&young).unwrap();
    let old = gate_slot(
        &w,
        "cpu",
        1,
        &gate_owner(std::process::id(), GateClass::Cpu),
        11 * 60,
    );
    let gpu = gate_slot(
        &w,
        "gpu",
        1,
        &gate_owner(std::process::id(), GateClass::Gpu),
        3 * 3600,
    );
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        vec![(FindingId::GateHeldLong, Status::Standing)],
        "gpu holders are never long: {report:?}"
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::GateHeldLong)
            .unwrap()
            .len(),
        1,
        "open"
    );
    run_tick(&mut w);
    assert_eq!(count(&w, "finding"), 1, "logged once");
    std::fs::remove_dir_all(&old).unwrap();
    std::fs::remove_dir_all(&gpu).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::GateHeldLong)
            .unwrap()
            .is_empty(),
        "cleared when the holder ended"
    );
}

#[test]
fn a_waiter_past_the_limit_is_starved_until_it_leaves() {
    use headwork_core::gate::GateClass;

    let mut w = gated_world("");
    w.config.gates.starved_min = 20;
    let dir = w.dir.path().join("slots").join("cpu");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("wait-{}", std::process::id()));
    write_aged(
        &file,
        &gate_owner(std::process::id(), GateClass::Cpu),
        10 * 60,
    );
    assert!(rules(&run_tick(&mut w)).is_empty(), "not yet");
    write_aged(
        &file,
        &gate_owner(std::process::id(), GateClass::Cpu),
        21 * 60,
    );
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report),
        vec![(FindingId::GateStarved, Status::Standing)],
        "{report:?}"
    );
    std::fs::remove_file(&file).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::GateStarved)
            .unwrap()
            .is_empty(),
        "cleared"
    );
}

fn daily_copies(w: &World) -> Vec<String> {
    std::fs::read_dir(w.home.root().join("backups"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("daily-"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn the_tick_copies_the_store_once_a_day_and_stays_quiet_after() {
    let mut w = world();
    run_tick(&mut w);
    assert_eq!(daily_copies(&w).len(), 1, "a copy under the home folder");
    assert_eq!(count(&w, "store-backup"), 1, "logged");
    run_tick(&mut w);
    assert_eq!(daily_copies(&w).len(), 1, "not due again");
    assert_eq!(count(&w, "store-backup"), 1, "a skip logs nothing");
    assert_eq!(count(&w, "store-backup-failed"), 0, "no failure");
}

#[test]
fn a_failed_copy_is_logged_leaves_no_partial_file_and_becomes_a_tick_error() {
    let mut w = world();
    std::fs::write(w.home.root().join("backups"), "a file, not a folder").unwrap();
    let report = run_tick(&mut w);
    assert_eq!(count(&w, "store-backup-failed"), 1, "logged");
    assert_eq!(count(&w, "store-backup"), 0, "nothing made");
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .contains(&"tick-error:stage:store_backup".to_owned()),
        "the finding names the stage"
    );
    assert!(report.usage.is_some(), "the stage after it ran");
}

const OUTSIDE_STEP: [&str; 4] = ["Escape", "Ctrl('u')", "/exit", "Enter"];

fn outside_ladder() -> Vec<&'static str> {
    OUTSIDE_STEP
        .iter()
        .chain(OUTSIDE_STEP.iter())
        .chain(["Ctrl('c')", "Ctrl('c')"].iter())
        .copied()
        .collect()
}

fn surface_of(w: &World, task: &Task) -> String {
    w.store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap()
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

/// A stand-in for a `claude` that leaves by itself after about `seconds`, as one that heeds `/exit` would.
fn leaving(seconds: u32) -> Child {
    if cfg!(windows) {
        Command::new("ping")
            .args(["-n", &(seconds + 1).to_string(), "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    } else {
        Command::new("sleep")
            .arg(seconds.to_string())
            .spawn()
            .unwrap()
    }
}

fn closing_apart(w: &mut World, slug: &str, launcher: u32, claude: u32) -> Task {
    let task = spawn_task(w, slug);
    start(w, &task, launcher, claude);
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    w.store.task(task.id).unwrap()
}

fn leftover_detail(report: &TickReport) -> String {
    report
        .lines
        .iter()
        .find(|line| line.rule == FindingId::LeftoverProcess)
        .unwrap()
        .detail
        .clone()
}

#[test]
fn a_closing_tasks_claude_that_stays_gets_the_whole_ladder_before_its_leftovers_end() {
    let mut w = world_with(true);
    w.config.watch.exit_grace_s = 1;
    w.limits.closing_grace = 0;
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    let task = closing_apart(&mut w, "stay", launcher.id(), claude.id());
    let surface = surface_of(&w, &task);
    let report = run_tick(&mut w);
    assert_eq!(typed_into(&w, &surface), outside_ladder(), "every step");
    assert_eq!(count(&w, "exit-ignored"), 3, "each step waited out first");
    assert!(
        leftover_detail(&report).contains("\"exited\":false"),
        "{report:?}"
    );
    assert!(
        wait_dead(claude.id()) && wait_dead(launcher.id()),
        "both ended after the ladder"
    );
    for child in [&mut launcher, &mut claude] {
        child.wait().unwrap();
    }
}

#[test]
fn a_closing_tasks_claude_that_leaves_is_recorded_exited_and_its_leftovers_still_end() {
    let mut w = world_with(true);
    w.config.watch.exit_grace_s = 8;
    w.limits.closing_grace = 0;
    let (mut launcher, mut claude) = (sleeper(), leaving(4));
    let task = closing_apart(&mut w, "leave", launcher.id(), claude.id());
    let surface = surface_of(&w, &task);
    let report = run_tick(&mut w);
    assert_eq!(
        typed_into(&w, &surface),
        OUTSIDE_STEP,
        "one step was enough"
    );
    assert_eq!(count(&w, "exit-ignored"), 0, "it left within the grace");
    assert!(
        leftover_detail(&report).contains("\"exited\":true"),
        "{report:?}"
    );
    assert!(
        wait_dead(launcher.id()),
        "the launcher that lingered is ended, so the finding holds"
    );
    for child in [&mut launcher, &mut claude] {
        child.wait().unwrap();
    }
}

#[test]
fn a_spawn_timeout_climbs_the_ladder_before_it_closes_the_pane() {
    let mut w = world_with(true);
    w.config.watch.exit_grace_s = 1;
    let task = spawn_task(&mut w, "slow");
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store
        .session_launched(&session.id, launcher.id(), claude.id(), "job")
        .unwrap();
    let surface = surface_of(&w, &task);
    w.limits.spawn_timeout = 0;
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "timed out");
    assert_eq!(typed_into(&w, &surface), outside_ladder(), "every step");
    let calls = w.host.calls();
    let last_key = calls
        .iter()
        .rposition(|c| c == &format!("send-key {surface} Ctrl('c')"))
        .unwrap();
    let closed = calls.iter().position(|c| c.starts_with("close-")).unwrap();
    assert!(
        last_key < closed,
        "the pane closes after the ladder: {calls:?}"
    );
    assert!(
        wait_dead(claude.id()) && wait_dead(launcher.id()),
        "ended after the ladder"
    );
    for child in [&mut launcher, &mut claude] {
        child.wait().unwrap();
    }
}

#[test]
fn a_merged_grace_climbs_the_ladder_before_it_ends_claude() {
    let mut w = world_with(true);
    w.config.watch.exit_grace_s = 1;
    let task = merged(&mut w, "done");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    let surface = surface_of(&w, &task);
    let claude = session.claude().unwrap().pid;
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing"
    );
    assert_eq!(typed_into(&w, &surface), outside_ladder(), "every step");
    assert_eq!(count(&w, "exit-ignored"), 3, "each step waited out first");
    assert!(wait_dead(claude), "ended after the ladder");
}

fn outbox_line(id: &str) -> String {
    let head = format!(
        "{{\"id\":\"{id}\",\"at\":\"t\",\"project\":\"-\",\"kind\":\"runs_failing\",\"streak\":2,"
    );
    format!(
        "{head}\"title\":\"Hourly runs failing\",\"message\":\"{id}\"}}
"
    )
}

fn pushed(w: &World) -> usize {
    w.host
        .calls()
        .iter()
        .filter(|call| call.starts_with("notify Hourly runs failing"))
        .count()
}

#[test]
fn the_tick_pushes_each_outbox_line_once_and_waits_for_a_partial_one() {
    let mut w = world_with(false);
    let outbox = w.dir.path().join("studio-push-outbox.jsonl");
    w.config.machine.push_outbox = Some(outbox.display().to_string());
    run_tick(&mut w);
    assert_eq!(pushed(&w), 0, "no file, no push");
    std::fs::write(
        &outbox,
        format!("{}{}", outbox_line("a"), "{\"id\":\"b\",\"ti"),
    )
    .unwrap();
    run_tick(&mut w);
    assert_eq!(pushed(&w), 1, "the complete line only");
    run_tick(&mut w);
    assert_eq!(pushed(&w), 1, "a repeated read sends nothing");
    std::fs::write(
        &outbox,
        format!(
            "{}{}{}",
            outbox_line("a"),
            outbox_line("b"),
            outbox_line("c")
        ),
    )
    .unwrap();
    run_tick(&mut w);
    assert_eq!(pushed(&w), 3, "b and c are new, a is not sent again");
    assert_eq!(
        w.store
            .last_event_id_field("push-outbox-sent")
            .unwrap()
            .as_deref(),
        Some("c"),
        "the cursor is the last id sent"
    );
}

#[test]
fn outbox_push_skips_in_none_mode_sends_the_newest_on_an_unknown_cursor_and_leaves_a_notice() {
    let mut w = world_with(false);
    let outbox = w.dir.path().join("studio-push-outbox.jsonl");
    w.config.machine.push_outbox = Some(outbox.display().to_string());
    std::fs::write(
        &outbox,
        format!(
            "{}{}{}",
            outbox_line("a"),
            outbox_line("b"),
            outbox_line("c")
        ),
    )
    .unwrap();
    w.config.machine.push = headwork_core::config::PushMode::None;
    run_tick(&mut w);
    assert_eq!(pushed(&w), 0, "push none sends nothing");
    w.config.machine.push = headwork_core::config::PushMode::Claude;
    run_tick(&mut w);
    assert_eq!(
        pushed(&w),
        1,
        "an unknown cursor sends the newest line only"
    );
    assert!(notified(&w, "Hourly runs failing"), "{:?}", w.host.calls());
    assert_eq!(
        w.store
            .last_event_id_field("push-outbox-sent")
            .unwrap()
            .as_deref(),
        Some("c"),
        "cursor"
    );
}

#[test]
fn an_epic_blocked_for_churn_is_a_standing_finding_until_it_is_unblocked() {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world();
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "Churning epic".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let shape = ItemShape {
        kind: Some(ItemKind::Epic),
        ..ItemShape::default()
    };
    let epic = w
        .store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id;
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(epic, &start).unwrap();
    w.store
        .block_epic_churn(epic, 5, Actor::Tick)
        .unwrap()
        .unwrap();
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::EpicChurn, Status::Standing)),
        "{:?}",
        rules(&report)
    );
    assert_eq!(
        w.store.open_finding_keys(FindingId::EpicChurn).unwrap(),
        [format!("epic-churn:{epic}")]
    );
    let unblock = BacklogMove::new(Target::Unblock, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(epic, &unblock).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicChurn)
            .unwrap()
            .is_empty(),
        "cleared once the user unblocked it"
    );
    let by_hand = BacklogMove::new(
        Target::Blocked {
            reason: headwork_core::backlog::BlockReason::Decision,
            note: Some("epic-churn: talk to X".to_owned()),
        },
        BacklogActor::User,
        Actor::User,
        true,
    );
    w.store.move_backlog_item(epic, &by_hand).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicChurn)
            .unwrap()
            .is_empty(),
        "a block by hand with the same note raises nothing"
    );
}

#[test]
fn an_epic_whose_runner_keeps_failing_is_a_standing_finding_logged_once() {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let mut w = world();
    let draft = |text: &str| BacklogDraft {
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
    };
    let shape = ItemShape {
        kind: Some(ItemKind::Epic),
        ..ItemShape::default()
    };
    let epic = w
        .store
        .add_backlog_item_shaped(
            &draft("Failing epic"),
            Actor::User,
            BacklogActor::User,
            None,
            &shape,
        )
        .unwrap()
        .id;
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(epic, &start).unwrap();
    let conn = rusqlite::Connection::open(w.home.store_path()).unwrap();
    conn.execute_batch("ALTER TABLE epic_replans RENAME TO epic_replans_away")
        .unwrap();
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(
        count(&w, "epic-runner-error"),
        1,
        "the same error is logged once"
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap(),
        [format!("epic-runner-error:{epic}")]
    );
    let done = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    w.store.move_backlog_item(epic, &done).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap()
            .is_empty(),
        "swept once the epic is no longer in progress"
    );
}

fn add_unstartable_child(w: &mut World, epic: i64, text: &str) -> i64 {
    use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus};
    use headwork_store::{ItemPlan, ItemShape};
    let draft = BacklogDraft {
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
    };
    let shape = ItemShape {
        parent: Some(epic),
        plan: ItemPlan {
            brief: Some("Goal: piece".to_owned()),
            task_kind: Some("code".to_owned()),
            model: Some("no-such-model".to_owned()),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    w.store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id
}

#[test]
fn a_runner_error_clears_on_a_clean_pass_and_is_logged_again_when_it_returns() {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, Target,
    };
    use headwork_store::{BacklogMove, ItemPlan, ItemShape};
    let mut w = world();
    let draft = |text: &str| BacklogDraft {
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
    };
    let epic_shape = ItemShape {
        kind: Some(ItemKind::Epic),
        ..ItemShape::default()
    };
    let epic = w
        .store
        .add_backlog_item_shaped(
            &draft("Recovering epic"),
            Actor::User,
            BacklogActor::User,
            None,
            &epic_shape,
        )
        .unwrap()
        .id;
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(epic, &start).unwrap();
    let broken = add_unstartable_child(&mut w, epic, "Broken piece");
    run_tick(&mut w);
    assert_eq!(
        count(&w, "epic-runner-error"),
        1,
        "the child's plan does not parse"
    );
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(broken, &cancel).unwrap();
    let child_shape = ItemShape {
        parent: Some(epic),
        plan: ItemPlan {
            brief: Some("Goal: piece".to_owned()),
            task_kind: Some("code".to_owned()),
            ..ItemPlan::default()
        },
        ..ItemShape::default()
    };
    let piece = w
        .store
        .add_backlog_item_shaped(
            &draft("Piece"),
            Actor::User,
            BacklogActor::User,
            None,
            &child_shape,
        )
        .unwrap()
        .id;
    run_tick(&mut w);
    assert_eq!(count(&w, "epic-runner-ok"), 1, "the start went through");
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap()
            .is_empty(),
        "cleared by the clean pass"
    );
    assert!(w.store.backlog_item(piece).unwrap().task.is_some());
    add_unstartable_child(&mut w, epic, "Broken again");
    run_tick(&mut w);
    assert_eq!(
        count(&w, "epic-runner-error"),
        2,
        "the same error, logged again after the clean pass"
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap(),
        [format!("epic-runner-error:{epic}")]
    );
}

#[test]
fn a_failing_pass_raises_the_pass_finding_until_a_clean_pass() {
    let mut w = world();
    let conn = rusqlite::Connection::open(w.home.store_path()).unwrap();
    conn.execute_batch("ALTER TABLE sessions RENAME TO sessions_away")
        .unwrap();
    run_tick(&mut w);
    conn.execute_batch("ALTER TABLE sessions_away RENAME TO sessions")
        .unwrap();
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap(),
        ["epic-runner-error:pass"]
    );
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Tick,
    };
    headwork::ops::spawn::pump(&mut w.store, &env).unwrap();
    let ok = w
        .store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "epic-runner-ok")
        .unwrap();
    assert_eq!(
        ok.data["epic"],
        serde_json::Value::Null,
        "the pass's own ok"
    );
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicRunnerError)
            .unwrap()
            .is_empty(),
        "swept after the clean pass"
    );
}

mod review_part_failure {
    use headwork::ops::review::{StartMode, start_in};
    use headwork_core::review::Level;
    use headwork_core::{Resolution, ReviewState};
    use headwork_store::ReviewRow;

    use super::*;

    const REVIEWS: &str =
        "\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n";

    fn running_review(w: &mut World) -> (Task, ReviewRow, Task) {
        let lead = spawn_task(w, "plan");
        commit_change(w, &lead);
        let child = sleeper();
        let pid = child.id();
        w.children.push(child);
        start(w, &lead, pid, pid);
        let lead = w.store.task(lead.id).unwrap();
        w.store
            .request_review(lead.id, "code", Level::Standard, "", Actor::Hook)
            .unwrap();
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        let started = start_in(&mut w.store, &env, &lead, StartMode::Auto).unwrap();
        let part = w.store.find_task(&started.part).unwrap().unwrap();
        (lead, started.review, part)
    }

    fn review_of(w: &World, lead: &Task) -> ReviewRow {
        w.store.reviews_of(lead.id).unwrap().pop().unwrap()
    }

    fn fail_launch(w: &mut World, part: &Task) {
        w.store
            .transition(part.id, &Trigger::LaunchFailed, Actor::User)
            .unwrap();
    }

    fn age_review(w: &World, minutes: u32) {
        let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
        let ago = format!("strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{minutes} minutes')");
        db.execute(&format!("UPDATE reviews SET requested_at = {ago}"), [])
            .unwrap();
        db.execute(
            &format!("UPDATE events SET at = {ago} WHERE type LIKE 'review-%'"),
            [],
        )
        .unwrap();
    }

    fn sql(w: &World, statement: &str) {
        let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
        db.execute(statement, []).unwrap();
    }

    fn lose_pane(w: &World, part: &Task) {
        let session = w.store.session_of(part.id).unwrap().unwrap();
        w.host
            .close_surface(&SurfaceId(session.host_surface.unwrap()))
            .unwrap();
    }

    fn notices_with(w: &World, needle: &str) -> usize {
        w.host
            .calls()
            .iter()
            .filter(|call| call.contains(needle))
            .count()
    }

    fn started_part(w: &mut World, part: &Task) {
        let child = sleeper();
        let pid = child.id();
        w.children.push(child);
        start(w, part, pid, pid);
    }

    fn asking_review(w: &mut World) -> (Task, ReviewRow) {
        asking_review_with(w, 1)
    }

    fn asking_review_with(w: &mut World, findings: u32) -> (Task, ReviewRow) {
        let (lead, review, part) = running_review(w);
        for number in 1..=findings {
            sql(
                w,
                &format!(
                    concat!(
                        "INSERT INTO review_findings (review_id, round, node, severity, summary, scenario, resolution) ",
                        "VALUES ({}, 1, 'design', 'important', 'wrong layer {}', 'it breaks', 'asked')"
                    ),
                    review.id, number
                ),
            );
        }
        sql(w, "UPDATE reviews SET state = 'asking'");
        let session = w.store.session_of(part.id).unwrap().unwrap();
        sql(
            w,
            &format!(
                concat!(
                    "INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at) ",
                    "VALUES ({}, '{}', 'question', 'Finding 1: keep it?', '[]', 'open', ",
                    "strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 minutes'))"
                ),
                part.id.0, session.id
            ),
        );
        sql(
            w,
            "UPDATE tasks SET state = 'needs_user' WHERE kind = 'review'",
        );
        (lead.clone(), review_of(w, &lead))
    }

    fn resolution_of_first(w: &World, review: &ReviewRow) -> Option<Resolution> {
        w.store.review_findings(review.id).unwrap()[0].resolution
    }

    fn ask_state(w: &World) -> String {
        let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
        db.query_row("SELECT state FROM asks", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn settling_a_review_left_asking_takes_the_pending_state_off_the_sidebar() {
        let mut w = world_extra(false, REVIEWS);
        w.config.machine.zellij_sidebar = true;
        let (_, review) = asking_review(&mut w);
        let session = w
            .store
            .session_of(review.part_id.unwrap())
            .unwrap()
            .unwrap();
        let (surface, before) = headwork::ops::sidebar::state_of(&w.store, &session.id)
            .unwrap()
            .unwrap();
        assert_eq!(before.status, SidebarStatus::Pending);
        run_tick(&mut w);
        let after = w
            .host
            .shown_states()
            .into_iter()
            .rfind(|(at, _)| *at == surface)
            .map(|(_, state)| state.status);
        assert!(
            after
                .as_ref()
                .is_some_and(|status| *status != SidebarStatus::Pending),
            "{after:?}"
        );
    }

    #[test]
    fn a_review_left_asking_is_settled_by_one_tick_with_enforcement_off() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, review) = asking_review(&mut w);
        let report = run_tick(&mut w);
        assert_eq!(
            resolution_of_first(&w, &review),
            Some(Resolution::ReviewerKept),
            "no waiting and no enforcement needed: {:?}",
            report.lines
        );
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Delivered,
            "the lead has it to fix"
        );
        assert_eq!(ask_state(&w), "answered", "the ask is answered");
        assert_eq!(
            w.store.task(review.part_id.unwrap()).unwrap().state,
            TaskState::Working,
            "the reviewer part is no longer waiting on the user"
        );
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.rule == FindingId::ReviewUnsettled
                    && line.status == Status::Applied),
            "{:?}",
            report.lines
        );
        assert_eq!(count(&w, "review-unsettled"), 1, "logged once");
        let text = headwork::ops::digest::digest(&w.store, &w.config)
            .unwrap()
            .render();
        assert!(
            text.contains(
                "Decided for you
- Review 1 of demo-plan: finding 1 kept by the reviewer; demo-plan fixes it; to drop: headwork review drop 1 --note \"<why>\""
            ),
            "{text}"
        );

        run_tick(&mut w);
        assert_eq!(
            count(&w, "review-unsettled"),
            1,
            "a second tick decides nothing more"
        );
    }

    #[test]
    fn every_asked_finding_gets_its_own_decision_and_the_digest_groups_them() {
        let mut w = world_extra(true, REVIEWS);
        let (_, review) = asking_review_with(&mut w, 3);
        run_tick(&mut w);
        let resolutions: Vec<_> = w
            .store
            .review_findings(review.id)
            .unwrap()
            .iter()
            .map(|row| row.resolution)
            .collect();
        assert_eq!(resolutions, vec![Some(Resolution::ReviewerKept); 3]);
        assert_eq!(count(&w, "review-unsettled"), 3, "one event per finding");
        let text = headwork::ops::digest::digest(&w.store, &w.config)
            .unwrap()
            .render();
        assert!(
            text.contains(
                "findings 1, 2, 3 kept by the reviewer; demo-plan fixes them; to drop: headwork review drop 1 2 3 --note \"<why>\""
            ),
            "{text}"
        );
    }

    #[test]
    fn a_review_left_asking_with_decided_findings_is_moved_on_and_its_ask_answered() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _) = asking_review(&mut w);
        sql(&w, "UPDATE review_findings SET resolution = 'user-kept'");
        run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Delivered,
            "moved on"
        );
        assert_eq!(ask_state(&w), "answered", "the ask is answered");
        assert_eq!(count(&w, "review-unsettled"), 0, "nothing was decided now");
        assert!(
            w.host
                .calls()
                .iter()
                .any(|call| call.contains("wait on you: 1 (wrong layer 1)")),
            "the lead is told which finding to fix: {:?}",
            w.host.calls()
        );
    }

    #[test]
    fn a_retried_settle_of_a_mixed_review_logs_each_finding_once_and_tells_every_waiting_one() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, review) = asking_review_with(&mut w, 3);
        let ids: Vec<i64> = w
            .store
            .review_findings(review.id)
            .unwrap()
            .iter()
            .map(|row| row.id)
            .collect();
        sql(
            &w,
            &format!(
                "UPDATE review_findings SET resolution = 'user-kept' WHERE id = {}",
                ids[1]
            ),
        );
        sql(
            &w,
            &format!(
                "UPDATE review_findings SET resolution = 'fix-rejected', note = 'still off by one' WHERE id = {}",
                ids[2]
            ),
        );
        sql(
            &w,
            &format!(
                concat!(
                    "INSERT INTO events (at, actor, task_id, type, data) VALUES ",
                    "(strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), 'tick', {}, 'review-unsettled', ",
                    "'{{\"review\":{},\"lead\":\"x\",\"finding\":{},\"summary\":\"wrong layer 1\",\"fallback\":\"keep\"}}')"
                ),
                lead.id.0, review.id, ids[0]
            ),
        );
        run_tick(&mut w);
        let resolutions: Vec<Option<Resolution>> = w
            .store
            .review_findings(review.id)
            .unwrap()
            .iter()
            .map(|row| row.resolution)
            .collect();
        assert_eq!(
            resolutions,
            vec![
                Some(Resolution::ReviewerKept),
                Some(Resolution::UserKept),
                Some(Resolution::FixRejected)
            ],
            "the asked finding is kept, the decided ones stay"
        );
        assert_eq!(
            count(&w, "review-unsettled"),
            1,
            "the finding an earlier try logged is not logged again"
        );
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Delivered,
            "moved on"
        );
        let told = w.host.calls().join("\n");
        assert!(
            told.contains(&format!("{} (wrong layer 1)", ids[0]))
                && told.contains(&format!("{} (wrong layer 2)", ids[1]))
                && told.contains(&format!(
                    "{} (wrong layer 3; note: still off by one)",
                    ids[2]
                )),
            "the lead hears of every finding that waits on it: {told}"
        );
    }

    #[test]
    fn the_old_timeout_settings_are_ignored() {
        let extra = format!(
            "{REVIEWS}unsettled_fallback = \"accept\"
unsettled_timeout_min = 0
"
        );
        let mut w = world_extra(true, &extra);
        let (_, review) = asking_review(&mut w);
        run_tick(&mut w);
        assert_eq!(
            resolution_of_first(&w, &review),
            Some(Resolution::ReviewerKept)
        );
    }

    /// Uses up every try of the part's start, which leaves it `failed`.
    fn starts_in_vain(w: &mut World) {
        overdue_tick(w);
        overdue_tick(w);
        overdue_tick(w);
    }

    fn lost_part(w: &mut World, part: &Task) {
        started_part(w, part);
        lose_pane(w, part);
        run_tick(w);
        assert_eq!(state(w, part), TaskState::Interrupted, "the pane is gone");
    }

    /// Lets the reviewer die once and come back, then die again.
    fn dies_twice(w: &mut World, part: &Task) {
        lost_part(w, part);
        interrupted_for(w, part, 700);
        run_tick(w);
        assert_eq!(state(w, part), TaskState::Spawning, "reopened");
        lost_part_again(w, part);
    }

    fn lost_part_again(w: &mut World, part: &Task) {
        started_part(w, part);
        lose_pane(w, part);
        run_tick(w);
    }

    #[test]
    fn a_reviewer_that_did_not_start_is_started_once_more_as_the_same_part() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        overdue_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Spawning, "started again");
        let review = review_of(&w, &lead);
        assert_eq!(review.state, ReviewState::Running, "the review goes on");
        assert_eq!(review.part_id, Some(part.id), "the same part");
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 1, "one reviewer");
        started_part(&mut w, &part);
        overdue_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Working, "it works");
    }

    #[test]
    fn a_reviewer_that_cannot_be_started_fails_its_review_and_the_lead_is_told_once() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        overdue_tick(&mut w);
        overdue_tick(&mut w);
        let report = overdue_tick(&mut w);
        let failed = review_of(&w, &lead);
        assert_eq!(failed.state, ReviewState::Failed, "the review is over");
        assert!(failed.finished_at.is_some(), "finished");
        assert!(
            w.store.open_review(lead.id).unwrap().is_none(),
            "the lead's done no longer waits"
        );
        assert_eq!(state(&w, &part), TaskState::Closed, "the part is closed");
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 0, "no other part");
        assert_eq!(
            w.store.open_finding_keys(FindingId::ReviewFailed).unwrap(),
            [format!("review-failed:{}", failed.id)],
            "the finding stands"
        );
        assert!(
            rules(&report).contains(&(FindingId::ReviewFailed, Status::Standing)),
            "{:?}",
            report.lines
        );
        let pane = surface(&w, &lead);
        let line = format!("send {pane} headwork: review 1 of demo-plan failed");
        let typed = |w: &World| {
            w.host
                .calls()
                .iter()
                .filter(|call| call.starts_with(&line) && call.contains("could not be started"))
                .count()
        };
        assert_eq!(typed(&w), 1, "{:?}", w.host.calls());
        assert!(
            w.host.calls().contains(&format!("send-key {pane} Enter")),
            "{:?}",
            w.host.calls()
        );
        run_tick(&mut w);
        assert_eq!(typed(&w), 1, "told once");
        let pushes = w
            .host
            .calls()
            .iter()
            .filter(|call| {
                call.starts_with("notify")
                    && call.to_lowercase().contains("review 1 of demo-plan failed")
            })
            .count();
        assert_eq!(pushes, 1, "pushed once: {:?}", w.host.calls());
    }

    #[test]
    fn a_reviewer_that_dies_once_is_reopened_and_takes_its_running_nodes_again() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, review, part) = running_review(&mut w);
        started_part(&mut w, &part);
        sql(
            &w,
            &format!(
                "INSERT INTO review_nodes (review_id, round, node, item, state, started_at) VALUES \
                 ({}, 1, 'correctness', 0, 'running', strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
                review.id
            ),
        );
        lose_pane(&w, &part);
        run_tick(&mut w);
        assert_eq!(review_of(&w, &lead).state, ReviewState::Running, "waits");
        interrupted_for(&w, &part, 700);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Spawning, "reopened");
        let after = review_of(&w, &lead);
        assert_eq!(
            (after.state, after.part_id),
            (ReviewState::Running, Some(part.id)),
            "the same review and part"
        );
        assert!(
            w.store
                .review_progress(&after)
                .unwrap()
                .instances
                .is_empty(),
            "the running node of the dead session was forgotten"
        );
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 1, "one reviewer");
    }

    #[test]
    fn a_reviewer_that_dies_twice_fails_its_review_and_is_closed() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        dies_twice(&mut w, &part);
        assert_eq!(review_of(&w, &lead).state, ReviewState::Failed, "failed");
        assert_eq!(notices_with(&w, "was lost again after"), 1, "told");
        assert!(
            !state(&w, &part).has_session() && state(&w, &part) != TaskState::Interrupted,
            "the part waits for nothing: {:?}",
            state(&w, &part)
        );
        run_tick(&mut w);
        assert_eq!(notices_with(&w, "was lost again after"), 1, "told once");
        assert_eq!(count(&w, "auto-resume"), 1, "reopened once");
    }

    #[test]
    fn an_old_machine_loss_does_not_reopen_a_dying_reviewer_for_ever() {
        let mut w = world_extra(false, REVIEWS);
        w.store
            .append_event(
                Actor::Tick,
                None,
                None,
                "machine-loss",
                &serde_json::json!({ "cause": "tasks-lost", "since_event": 1 }),
            )
            .unwrap();
        let (lead, _, part) = running_review(&mut w);
        dies_twice(&mut w, &part);
        assert_eq!(review_of(&w, &lead).state, ReviewState::Failed, "failed");
        assert_eq!(count(&w, "auto-resume"), 1, "reopened once");
    }

    #[test]
    fn a_reviewer_whose_session_ended_mid_review_is_reopened_once_too() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        let session = newest_session(&w, &part).id;
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Hook)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Interrupted, "ended");
        assert_eq!(review_of(&w, &lead).state, ReviewState::Running, "waits");
        interrupted_for(&w, &part, 700);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Spawning, "reopened");
    }

    #[test]
    fn a_dead_reviewer_of_a_finished_review_is_not_reopened() {
        let mut w = world_extra(false, REVIEWS);
        let (_, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        let session = newest_session(&w, &part).id;
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Hook)
            .unwrap();
        finish_review(&w, 2);
        run_tick(&mut w);
        interrupted_for(&w, &part, 700);
        run_tick(&mut w);
        assert_eq!(
            state(&w, &part),
            TaskState::Interrupted,
            "left to its close"
        );
    }

    #[test]
    fn a_lost_reviewer_waits_while_dispatch_is_paused_and_its_review_goes_on() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        lost_part(&mut w, &part);
        interrupted_for(&w, &part, 700);
        headwork::ops::dispatch::pause(&mut w.store, None, Actor::User).unwrap();
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Interrupted, "paused");
        assert_eq!(review_of(&w, &lead).state, ReviewState::Running, "waits");
    }

    fn probe_event(w: &World, part: &Task, ok: bool) {
        let session = w.store.session_of(part.id).unwrap().unwrap();
        w.store
            .append_event(
                Actor::Hook,
                Some(part.id),
                Some(&session.id),
                "mcp-probe",
                &serde_json::json!({ "ok": ok, "tools": 0, "error": "could not start the server" }),
            )
            .unwrap();
    }

    fn connect_event(w: &World, part: &Task) {
        let session = w.store.session_of(part.id).unwrap().unwrap();
        w.store
            .append_event(
                Actor::Worker,
                Some(part.id),
                Some(&session.id),
                "reviewer-connected",
                &serde_json::json!({ "review": 1, "session": session.id }),
            )
            .unwrap();
    }

    #[test]
    fn a_reviewer_without_the_headwork_tools_counts_as_lost_and_the_second_time_fails_the_review() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        let first = newest_session(&w, &part).id;
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Working, "no probe, no finding");
        probe_event(&w, &part, false);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Interrupted, "ended");
        assert_eq!(review_of(&w, &lead).state, ReviewState::Running, "waits");
        interrupted_for(&w, &part, 700);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Spawning, "reopened");
        assert_ne!(newest_session(&w, &part).id, first, "a new session");
        started_part(&mut w, &part);
        probe_event(&w, &part, false);
        run_tick(&mut w);
        assert_eq!(review_of(&w, &lead).state, ReviewState::Failed, "twice");
    }

    #[test]
    fn a_reviewer_that_reached_the_tools_is_left_alone() {
        for (ok, connects) in [(true, false), (false, true)] {
            let mut w = world_extra(true, REVIEWS);
            let (lead, _, part) = running_review(&mut w);
            started_part(&mut w, &part);
            probe_event(&w, &part, ok);
            if connects {
                connect_event(&w, &part);
            }
            run_tick(&mut w);
            assert_eq!(state(&w, &part), TaskState::Working, "{ok} {connects}");
            assert_eq!(review_of(&w, &lead).state, ReviewState::Running);
        }
    }

    #[test]
    fn a_live_reviewer_keeps_its_review_however_old_it_is() {
        let mut w = world_extra(true, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        age_review(&w, 120);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Working, "still working");
        assert_eq!(review_of(&w, &lead).part_id, Some(part.id), "same part");
    }

    #[test]
    fn a_dropped_part_is_left_to_the_close_path() {
        let mut w = world_extra(true, REVIEWS);
        let (_, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        w.store.drop_task(part.id, Actor::User).unwrap();
        let report = run_tick(&mut w);
        assert!(!applied(&report, FindingId::ReviewFailed), "{report:?}");
    }

    #[test]
    fn a_review_failed_finding_clears_when_the_lead_is_gone() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, _) = running_review(&mut w);
        starts_in_vain(&mut w);
        assert_eq!(
            w.store
                .open_finding_keys(FindingId::ReviewFailed)
                .unwrap()
                .len(),
            1,
            "stands"
        );
        w.store.drop_task(lead.id, Actor::User).unwrap();
        run_tick(&mut w);
        assert!(
            w.store
                .open_finding_keys(FindingId::ReviewFailed)
                .unwrap()
                .is_empty(),
            "swept once the lead is dropped"
        );
    }

    fn commit_change(w: &World, task: &Task) {
        let dir = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
        std::fs::write(dir.join("change.txt"), "change").unwrap();
        git(&dir, &["add", "change.txt"]);
        git(&dir, &["commit", "-q", "-m", "change"]);
    }

    fn working_lead(w: &mut World) -> Task {
        let lead = spawn_task(w, "plan");
        commit_change(w, &lead);
        let child = sleeper();
        let pid = child.id();
        w.children.push(child);
        start(w, &lead, pid, pid);
        w.store.task(lead.id).unwrap()
    }

    fn requested_review(w: &mut World, lead: &Task, minutes: u32) {
        w.store
            .request_review(lead.id, "code", Level::Standard, "", Actor::Hook)
            .unwrap();
        age_review(w, minutes);
    }

    fn record_lead_pr(w: &mut World, lead: &Task, state: &str) {
        w.store
            .record_pr(
                lead.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 7,
                    url: "https://github.com/acme/demo/pull/7",
                    state,
                },
                Actor::Worker,
            )
            .unwrap();
    }

    fn finish_review(w: &World, minutes: u32) {
        sql(
            w,
            &format!(
                "UPDATE reviews SET state = 'done', finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{minutes} minutes')"
            ),
        );
    }

    #[test]
    fn a_finished_review_whose_part_stays_open_has_it_closed() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, review, part) = running_review(&mut w);
        started_part(&mut w, &part);
        finish_review(&w, 11);
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 1, "held before");
        let report = run_tick(&mut w);
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.rule == FindingId::ReviewPartClosed
                    && line.status == Status::Applied),
            "{:?}",
            report.lines
        );
        assert_eq!(
            state(&w, &part),
            TaskState::Closed,
            "the part is closed: {:?}",
            report.lines
        );
        assert_eq!(
            w.store.live_parts(lead.id).unwrap(),
            0,
            "the lead is no longer held"
        );
        assert_eq!(review_of(&w, &lead).id, review.id);
    }

    #[test]
    fn a_review_finished_two_minutes_ago_keeps_its_part() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        finish_review(&w, 2);
        let report = run_tick(&mut w);
        assert!(
            report
                .lines
                .iter()
                .all(|line| line.rule != FindingId::ReviewPartClosed),
            "{:?}",
            report.lines
        );
        assert_eq!(state(&w, &part), TaskState::Working, "still working");
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 1);
    }

    #[test]
    fn a_review_requested_long_ago_is_cancelled_when_the_work_merged() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        record_lead_pr(&mut w, &lead, "merged");
        requested_review(&mut w, &lead, 31);
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Cancelled,
            "{:?}",
            report.lines
        );
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.rule == FindingId::ReviewNeverStarted
                    && line.status == Status::Applied),
            "{:?}",
            report.lines
        );
    }

    /// Lets `minutes` pass for everything the store logged about the lead.
    fn lead_waits(w: &World, lead: &Task, minutes: u32) {
        sql(
            w,
            &format!(
                "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', at, '-{minutes} minutes') WHERE task_id = {}",
                lead.id.0
            ),
        );
    }

    #[test]
    fn a_review_that_never_got_a_reviewer_fails_after_an_hour_and_its_lead_is_told() {
        let mut w = world_extra(false, REVIEWS);
        let lead = in_review_lead(&mut w);
        requested_review(&mut w, &lead, 200);
        let tick_leaves_it = |w: &mut World, why: &str| {
            run_tick(w);
            let review = review_of(w, &lead);
            assert_eq!(review.state, ReviewState::Requested, "{why}");
            assert_eq!(review.part_id, None, "the tick starts no reviewer");
        };
        lead_waits(&w, &lead, 59);
        tick_leaves_it(&mut w, "in review for 59 minutes");
        let session = newest_session(&w, &lead).id;
        session_ask(&mut w, &lead, &session);
        lead_waits(&w, &lead, 120);
        tick_leaves_it(&mut w, "it waits on the user");
        let closed = w
            .store
            .supersede_session_asks(
                &session,
                Actor::Hook,
                headwork_store::SupersedeReason::UserTypedPast,
            )
            .unwrap();
        assert_eq!(closed, 1, "the user answered by typing");
        tick_leaves_it(&mut w, "it was answered just now");
        lead_waits(&w, &lead, 61);
        sql(
            &w,
            "UPDATE sessions SET last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
        );
        run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Failed,
            "a turn that headwork's own line started holds nothing"
        );
        let pane = surface(&w, &lead);
        let told = format!("send {pane} headwork: review 1 never started and is failed");
        assert!(
            w.host.calls().iter().any(|call| call.starts_with(&told)),
            "{:?}",
            w.host.calls()
        );
        assert!(w.store.open_review(lead.id).unwrap().is_none(), "not open");
    }

    #[test]
    fn a_working_lead_with_an_open_recorded_pull_request_waits() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        record_lead_pr(&mut w, &lead, "open");
        requested_review(&mut w, &lead, 31);
        let report = run_tick(&mut w);
        assert_eq!(state(&w, &lead), TaskState::Working, "still working");
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Requested,
            "{:?}",
            report.lines
        );
        assert!(
            report
                .lines
                .iter()
                .all(|line| line.rule != FindingId::ReviewNeverStarted),
            "{:?}",
            report.lines
        );
    }

    fn in_review_lead(w: &mut World) -> Task {
        let lead = working_lead(w);
        w.git.set("plan", pr(PrState::Open));
        run_tick(w);
        assert_eq!(state(w, &lead), TaskState::InReview, "in review");
        lead
    }

    #[test]
    fn a_review_is_cancelled_when_the_lead_itself_is_merged() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        requested_review(&mut w, &lead, 31);
        sql(
            &w,
            &format!("UPDATE tasks SET state = 'merged' WHERE id = {}", lead.id.0),
        );
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Cancelled,
            "{:?}",
            report.lines
        );
    }

    #[test]
    fn a_review_of_a_dropped_lead_is_left_alone() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        requested_review(&mut w, &lead, 31);
        w.store.drop_task(lead.id, Actor::User).unwrap();
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Requested,
            "{:?}",
            report.lines
        );
        assert!(
            report
                .lines
                .iter()
                .all(|line| line.rule != FindingId::ReviewNeverStarted),
            "{:?}",
            report.lines
        );
    }

    #[test]
    fn a_dropped_part_of_a_finished_review_is_closed_without_dropping_it_again() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        w.store.drop_task(part.id, Actor::User).unwrap();
        finish_review(&w, 11);
        let report = run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Closed, "{:?}", report.lines);
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 0);
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.rule == FindingId::ReviewPartClosed),
            "{:?}",
            report.lines
        );
    }

    #[test]
    fn a_failed_part_of_a_finished_review_is_closed() {
        let mut w = world_extra(false, REVIEWS);
        let (lead, _, part) = running_review(&mut w);
        fail_launch(&mut w, &part);
        assert_eq!(state(&w, &part), TaskState::Failed, "failed first");
        finish_review(&w, 11);
        let report = run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Closed, "{:?}", report.lines);
        assert_eq!(w.store.live_parts(lead.id).unwrap(), 0);
    }

    #[test]
    fn closing_a_finished_reviews_part_happens_once() {
        let mut w = world_extra(false, REVIEWS);
        let (_, _, part) = running_review(&mut w);
        started_part(&mut w, &part);
        finish_review(&w, 11);
        run_tick(&mut w);
        assert_eq!(state(&w, &part), TaskState::Closed, "closed");
        let again = run_tick(&mut w);
        assert!(
            again
                .lines
                .iter()
                .all(|line| line.rule != FindingId::ReviewPartClosed),
            "{:?}",
            again.lines
        );
    }

    #[test]
    fn a_review_requested_long_ago_is_left_while_the_lead_has_no_pull_request() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        requested_review(&mut w, &lead, 31);
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Requested,
            "{:?}",
            report.lines
        );
    }

    #[test]
    fn a_review_requested_over_an_hour_ago_is_cancelled_when_the_lead_has_no_pull_request() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        requested_review(&mut w, &lead, 61);
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Cancelled,
            "{:?}",
            report.lines
        );
    }

    #[test]
    fn a_review_requested_five_minutes_ago_is_left_even_with_an_open_pull_request() {
        let mut w = world_extra(false, REVIEWS);
        let lead = working_lead(&mut w);
        record_lead_pr(&mut w, &lead, "open");
        requested_review(&mut w, &lead, 5);
        let report = run_tick(&mut w);
        assert_eq!(
            review_of(&w, &lead).state,
            ReviewState::Requested,
            "{:?}",
            report.lines
        );
    }
}

#[test]
fn a_failing_item_runner_stands_as_a_finding_until_a_pass_goes_through() {
    let mut w = world();
    let conn = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::ItemRunnerError)
            .unwrap()
            .is_empty(),
        "nothing fails"
    );
    conn.execute_batch("ALTER TABLE backlog_items RENAME COLUMN go_at TO go_at_off")
        .unwrap();
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(
        count(&w, "item-runner-error"),
        1,
        "the same error is logged once"
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::ItemRunnerError)
            .unwrap(),
        ["item-runner-error"]
    );
    conn.execute_batch("ALTER TABLE backlog_items RENAME COLUMN go_at_off TO go_at")
        .unwrap();
    run_tick(&mut w);
    assert_eq!(count(&w, "item-runner-ok"), 1, "a clean pass clears it");
    assert!(
        w.store
            .open_finding_keys(FindingId::ItemRunnerError)
            .unwrap()
            .is_empty(),
        "swept once a pass goes through"
    );
}

fn db(w: &World) -> rusqlite::Connection {
    rusqlite::Connection::open(w.home.store_path()).unwrap()
}

fn plan_consumed(w: &World, task: &Task) {
    w.store
        .append_event(
            Actor::Worker,
            Some(task.id),
            None,
            "review-planned",
            &serde_json::json!({
                "level": headwork_core::review::Level::Standard.number(),
                "flow": "default",
                "review": 1
            }),
        )
        .unwrap();
}

#[test]
fn a_keep_task_gets_its_planned_review_again_for_the_next_pull_request() {
    let mut w = world_with(true);
    let (task, _) = working(&mut w, "sand");
    make_keep(&w, &task);
    plan_consumed(&w, &task);
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(
        w.store.task(task.id).unwrap().review_plan,
        Some(headwork_core::review::Level::Standard),
        "re-armed"
    );
}

#[test]
fn a_keep_task_whose_plan_the_user_cleared_or_that_never_had_one_is_not_re_armed() {
    for cleared in [true, false] {
        let mut w = world_with(true);
        let (task, _) = working(&mut w, "sand");
        make_keep(&w, &task);
        if cleared {
            plan_consumed(&w, &task);
            w.store
                .set_review_plan(task.id, None, headwork_core::DecidedBy::User, Actor::User)
                .unwrap();
        }
        w.git.set("sand", pr(PrState::Merged));
        run_tick(&mut w);
        assert_eq!(
            w.store.task(task.id).unwrap().review_plan,
            None,
            "cleared {cleared}"
        );
    }
}

fn add_demo_items(w: &mut World, texts: &[&str]) -> Vec<i64> {
    texts
        .iter()
        .map(|text| {
            let draft = headwork_core::backlog::BacklogDraft::from_line("demo", text);
            w.store.add_backlog_item(&draft, Actor::User).unwrap().id
        })
        .collect()
}

fn item_status(w: &World, id: i64) -> headwork_core::backlog::BacklogStatus {
    w.store.backlog_item(id).unwrap().draft.status
}

#[test]
fn a_merged_pull_request_finishes_the_open_items_it_names_and_only_those() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Named", "Also named", "Not named", "Gone later"]);
    let url = "https://github.com/acme/demo/pull/7";
    w.git.set_text(
        url,
        &format!(
            "feat: sand\n\n(backlog #{}, #{}, #9999)\n\nCloses #{}",
            ids[0], ids[1], ids[2]
        ),
    );
    w.git.set("sand", pr(PrState::Open));
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::InReview);
    assert_eq!(
        item_status(&w, ids[0]),
        headwork_core::backlog::BacklogStatus::Backlog,
        "an open pull request closes nothing"
    );
    w.git.set("sand", pr(PrState::Merged));
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        rules(&report)
    );
    let done = headwork_core::backlog::BacklogStatus::Done;
    assert_eq!(item_status(&w, ids[0]), done);
    assert_eq!(item_status(&w, ids[1]), done);
    assert_eq!(
        item_status(&w, ids[2]),
        headwork_core::backlog::BacklogStatus::Backlog,
        "a bare #N names no item"
    );
    let note = w.store.backlog_item(ids[0]).unwrap().draft.done_note;
    assert_eq!(
        note.as_deref(),
        Some("named by merged pull request https://github.com/acme/demo/pull/7")
    );
    assert_eq!(count(&w, "pr-names-read"), 1);
    run_tick(&mut w);
    assert_eq!(count(&w, "pr-names-read"), 1, "read once");
}

#[test]
fn an_item_a_live_task_works_on_is_left_to_that_task() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Taken"]);
    let spawned = headwork_store::BacklogMove::new(
        headwork_core::backlog::Target::InProgress,
        headwork_core::backlog::BacklogActor::User,
        Actor::User,
        true,
    )
    .with_via(headwork_core::backlog::MoveVia::Spawn);
    let linked = headwork_store::BacklogMove {
        link: Some(task.id),
        ..spawned
    };
    w.store.move_backlog_item(ids[0], &linked).unwrap();
    let url = "https://github.com/acme/demo/pull/7";
    w.git.set_text(url, &format!("backlog #{}", ids[0]));
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    let item = w.store.backlog_item(ids[0]).unwrap();
    assert!(
        item.draft
            .done_note
            .as_deref()
            .is_some_and(|note| note.starts_with("task demo-sand merged")),
        "the task's own end finished it, not the name: {item:?}"
    );
}

#[test]
fn done_cancelled_and_other_project_items_stay_as_they_are() {
    use headwork_core::backlog::{BacklogActor, BacklogStatus, Target};
    let mut w = world();
    let (_, _) = working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Done", "Cancelled"]);
    let other = headwork_core::backlog::BacklogDraft::from_line("elsewhere", "Foreign");
    let foreign = w.store.add_backlog_item(&other, Actor::User).unwrap().id;
    for (id, target) in [(ids[0], Target::Done), (ids[1], Target::Cancelled)] {
        let request =
            headwork_store::BacklogMove::new(target, BacklogActor::User, Actor::User, true);
        w.store.move_backlog_item(id, &request).unwrap();
    }
    w.git.set_text(
        "https://github.com/acme/demo/pull/7",
        &format!("backlog #{}, #{}, #{foreign}", ids[0], ids[1]),
    );
    w.git.set("sand", pr(PrState::Merged));
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "refusals are no errors: {:?}",
        rules(&report)
    );
    assert_eq!(item_status(&w, ids[0]), BacklogStatus::Done);
    assert_eq!(item_status(&w, ids[1]), BacklogStatus::Cancelled);
    assert_eq!(item_status(&w, foreign), BacklogStatus::Backlog);
    assert_eq!(count(&w, "pr-names-read"), 1);
}

#[test]
fn a_text_that_cannot_be_read_is_a_tick_error_and_is_read_again_next_tick() {
    let mut w = world();
    let (_, _) = working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Named"]);
    w.git.set_text(
        "https://github.com/acme/demo/pull/7",
        &format!("backlog #{}", ids[0]),
    );
    w.git.set("sand", pr(PrState::Merged));
    w.git.set_texts_down(true);
    let report = run_tick(&mut w);
    assert!(
        rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        rules(&report)
    );
    assert_eq!(count(&w, "pr-names-read"), 0, "nothing recorded");
    assert_eq!(
        item_status(&w, ids[0]),
        headwork_core::backlog::BacklogStatus::Backlog
    );
    w.git.set_texts_down(false);
    run_tick(&mut w);
    assert_eq!(
        item_status(&w, ids[0]),
        headwork_core::backlog::BacklogStatus::Done
    );
    assert_eq!(count(&w, "pr-names-read"), 1);
}

#[test]
fn a_task_closed_before_the_tick_saw_the_merge_still_finishes_the_items_it_names() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Named"]);
    w.git.set_text(
        "https://github.com/acme/demo/pull/7",
        &format!("backlog #{}", ids[0]),
    );
    w.git.set("sand", pr(PrState::Merged));
    w.store
        .append_event(
            Actor::Worker,
            Some(task.id),
            None,
            "report",
            &serde_json::json!({ "status": "done" }),
        )
        .unwrap();
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Worker,
    };
    headwork::ops::close::begin_own_close(&mut w.store, &env, &w.git, task.id).unwrap();
    assert_eq!(
        item_status(&w, ids[0]),
        headwork_core::backlog::BacklogStatus::Done
    );
}

#[test]
fn a_name_skips_an_item_a_live_task_holds_and_an_epic_and_still_finishes_the_rest() {
    use headwork_core::backlog::{BacklogActor, BacklogStatus, ItemKind, MoveVia, Target};
    let mut w = world();
    let (_, _) = working(&mut w, "sand");
    let (dune, _) = working(&mut w, "dune");
    let held = add_demo_items(&mut w, &["Held"])[0];
    let claim = headwork_store::BacklogMove {
        link: Some(dune.id),
        ..headwork_store::BacklogMove::new(
            Target::InProgress,
            BacklogActor::User,
            Actor::User,
            true,
        )
        .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(held, &claim).unwrap();
    let draft = headwork_core::backlog::BacklogDraft::from_line("demo", "Epic");
    let shape = headwork_store::ItemShape {
        kind: Some(ItemKind::Epic),
        ..headwork_store::ItemShape::default()
    };
    let epic = w
        .store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id;
    let plain = add_demo_items(&mut w, &["Plain"])[0];
    w.git.set_text(
        "https://github.com/acme/demo/pull/7",
        &format!("backlog #{held}, #{epic}, #{plain}"),
    );
    w.git.set("sand", pr(PrState::Merged));
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        rules(&report)
    );
    assert_eq!(item_status(&w, held), BacklogStatus::InProgress);
    assert_eq!(item_status(&w, epic), BacklogStatus::Backlog);
    assert_eq!(item_status(&w, plain), BacklogStatus::Done);
    let events = w
        .store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap();
    let read = events.iter().find(|e| e.kind == "pr-names-read").unwrap();
    assert_eq!(read.data["closed"], serde_json::json!([plain]), "{read:?}");
}

fn sql_for(w: &World, statement: &str) {
    db(w).execute(statement, []).unwrap();
}

/// Spawns `other` on the surface the host numbers like `task`'s, then writes `task`'s place back, as a row holds it
/// when the store has not seen the newer pane take it.
fn spawn_over(w: &mut World, task: &Task, other: &str) -> Task {
    let row = w.store.session_of(task.id).unwrap().unwrap();
    w.host.reset_numbering("elsewhere");
    let other = spawn_task(w, other);
    db(w)
        .execute(
            "UPDATE sessions SET host_workspace = ?1, host_surface = ?2 WHERE id = ?3",
            rusqlite::params![row.host_workspace, row.host_surface, row.id],
        )
        .unwrap();
    other
}

fn close_pane(w: &World, task: &Task) {
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.host
        .close_surface(&SurfaceId(session.host_surface.unwrap()))
        .unwrap();
}

fn lost_task(w: &mut World, slug: &str) -> Task {
    let (task, _) = working(w, slug);
    close_pane(w, &task);
    run_tick(w);
    assert_eq!(state(w, &task), TaskState::Interrupted, "interrupted");
    task
}

fn interrupted_for(w: &World, task: &Task, seconds: u32) {
    sql_for(
        w,
        &format!(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE task_id = {} AND
             type = 'transition' AND json_extract(data, '$.to') = 'interrupted'",
            task.id.0
        ),
    );
}

/// Lets the reopened task start, then loses its session again.
fn lose_again(w: &mut World, task: &Task) {
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    let current = w.store.task(task.id).unwrap();
    start(w, &current, pid, pid);
    close_pane(w, task);
    run_tick(w);
    assert_eq!(state(w, task), TaskState::Interrupted, "lost again");
}

/// Puts the task's last reopening `seconds` before the loss that interrupted it now.
fn reopened_before_loss(w: &World, task: &Task, seconds: u32) {
    sql_for(
        w,
        &format!(
            "UPDATE events SET at = (SELECT strftime('%Y-%m-%dT%H:%M:%fZ', MAX(lost.at), '-{seconds} seconds')
                 FROM events lost WHERE lost.task_id = {id} AND json_extract(lost.data, '$.to') = 'interrupted'
                   AND lost.id = (SELECT MAX(id) FROM events WHERE task_id = {id} AND type = 'transition'
                                  AND json_extract(data, '$.to') = 'interrupted'))
             WHERE task_id = {id} AND type = 'transition' AND json_extract(data, '$.trigger') = 'resume'",
            id = task.id.0
        ),
    );
}

#[test]
fn a_lost_task_is_reopened_once_and_one_lost_again_soon_is_not() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    assert_eq!(count(&w, "auto-resume"), 0, "settling for a minute");
    interrupted_for(&w, &task, 700);
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "resumed");
    assert_eq!(count(&w, "auto-resume"), 1, "logged");
    assert!(
        rules(&report).contains(&(FindingId::AutoResume, Status::Applied)),
        "{:?}",
        report.lines
    );
    assert!(!notified(&w, "demo-sand"), "{:?}", w.host.calls());
    lose_again(&mut w, &task);
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "asked about");
    assert_eq!(count(&w, "auto-resume"), 1, "no second resume");
}

#[test]
fn a_lost_task_is_not_resumed_while_the_machine_parks_or_is_parked() {
    for mode in [MachineMode::Parking, MachineMode::Parked] {
        let mut w = world();
        let task = lost_task(&mut w, "sand");
        interrupted_for(&w, &task, 700);
        w.store.set_machine_mode(mode, Actor::User).unwrap();
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Interrupted, "{mode:?}");
        assert_eq!(count(&w, "auto-resume"), 0, "{mode:?}");
    }
}

fn events_named(w: &World, kind: &str) -> Vec<headwork_store::EventRecord> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn link_item(w: &mut World, item: i64, task: &Task) {
    let claim = headwork_store::BacklogMove {
        link: Some(task.id),
        ..headwork_store::BacklogMove::new(
            headwork_core::backlog::Target::InProgress,
            headwork_core::backlog::BacklogActor::User,
            Actor::User,
            true,
        )
        .with_via(headwork_core::backlog::MoveVia::Spawn)
    };
    w.store.move_backlog_item(item, &claim).unwrap();
}

fn auto_resume_events(w: &World) -> Vec<headwork_store::EventRecord> {
    events_named(w, "auto-resume")
}

#[test]
fn an_auto_resume_that_fails_to_open_is_logged() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    interrupted_for(&w, &task, 700);
    std::fs::remove_dir_all(w.dir.path().join("demo-sand")).unwrap();
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Failed, "the folder is gone");
    let events = auto_resume_events(&w);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].data["outcome"], "failed", "{events:?}");
}

#[test]
fn an_auto_resume_that_drops_a_task_with_an_ended_item_is_logged() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let (task, _) = working(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    close_pane(&w, &task);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted);
    sql_for(
        &w,
        &format!(
            "UPDATE backlog_items SET status = 'done' WHERE id = {}",
            ids[0]
        ),
    );
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    let events = auto_resume_events(&w);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].data["outcome"], "dropped", "{events:?}");
    assert_ne!(state(&w, &task), TaskState::Interrupted, "dropped");
}

#[test]
fn a_session_the_user_ended_is_not_resumed() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "left to the user");
    assert_eq!(count(&w, "auto-resume"), 0);
}

#[test]
fn a_retry_resumes_the_interrupted_task_of_an_item_at_once() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let task = lost_task(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    assert_eq!(count(&w, "auto-resume"), 0, "the tick has not resumed it");
    let env = env_as!(w, Actor::User);
    let retried = headwork::ops::resume_backlog::retry(&mut w.store, &env, ids[0]).unwrap();
    assert!(retried.resumed, "{retried:?}");
    assert_eq!(retried.respawned.task, "demo-sand", "{retried:?}");
    assert_eq!(
        state(&w, &task),
        TaskState::Spawning,
        "a fresh session starts"
    );
    assert!(
        panes_of(&w, &task)[0].command.contains("--fresh --crash"),
        "from the brief and the recap"
    );
    assert_eq!(count(&w, "auto-resume"), 1, "logged");
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(
        count(&w, "auto-resume"),
        1,
        "no second resume from the tick"
    );
}

#[test]
fn a_retry_of_a_working_task_is_refused_and_a_paused_one_says_why() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand", "Dust"]);
    let (working_task, _) = working(&mut w, "sand");
    link_item(&mut w, ids[0], &working_task);
    let env = env_as!(w, Actor::User);
    let refused = headwork::ops::resume_backlog::retry(&mut w.store, &env, ids[0]).unwrap_err();
    assert!(
        format!("{refused:#}").contains("task demo-sand already works on it"),
        "{refused:#}"
    );
    assert_eq!(state(&w, &working_task), TaskState::Working, "left alone");
    let lost = lost_task(&mut w, "dust");
    link_item(&mut w, ids[1], &lost);
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let env = env_as!(w, Actor::User);
    let paused = headwork::ops::resume_backlog::retry(&mut w.store, &env, ids[1]).unwrap_err();
    assert!(
        format!("{paused:#}").contains("dispatch is paused"),
        "{paused:#}"
    );
    assert_eq!(state(&w, &lost), TaskState::Interrupted, "not resumed");
    let started = headwork::ops::backlog::start(&mut w.store, &env, ids[1]).unwrap_err();
    let text = format!("{started:#}");
    assert!(
        text.contains("already works on it") && text.contains("interrupted"),
        "{text}"
    );
    assert!(text.contains("dispatch runs again"), "{text}");
}

fn stale_events(w: &World, task: &Task) -> usize {
    w.store
        .events(EventFilter {
            task: Some(task.id),
            limit: 300,
        })
        .unwrap()
        .iter()
        .filter(|event| event.kind == "stale-place-skipped")
        .count()
}

#[test]
fn a_second_start_leaves_a_pane_alone_that_another_task_holds_now() {
    let mut w = world_with(true);
    let sand = spawn_task(&mut w, "sand");
    let rock = spawn_over(&mut w, &sand, "rock");
    for kind in OPENING {
        age_sign(&w, &sand, kind, 1000);
    }
    run_tick(&mut w);
    assert_eq!(count(&w, "launch-retry"), 1, "sand timed out");
    assert_eq!(state(&w, &rock), TaskState::Spawning, "rock did not");
    assert_eq!(stale_events(&w, &sand), 1, "{:?}", w.host.calls());
    assert!(
        w.host
            .panes()
            .unwrap()
            .iter()
            .any(|pane| pane.label == "demo/rock" && pane.running),
        "rock's pane still runs: {:?}",
        w.host.calls()
    );
}

fn session_end(w: &World, task: &Task, session: &str, reason: &str) {
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(session),
            "session-end",
            &serde_json::json!({ "reason": reason }),
        )
        .unwrap();
}

fn launcher_exited(w: &World, task: &Task, session: &str, code: i32) {
    std::fs::write(w.home.config_path(), &w.config_text).unwrap();
    headwork::ops::launch::exited(&w.home, session, Some(task.id), Some(code), 1).unwrap();
}

fn session_state(w: &World, session: &str) -> SessionState {
    w.store.session(session).unwrap().unwrap().0.state
}

#[test]
fn a_zellij_kill_with_no_session_end_is_lost_and_resumed() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let ask = session_ask(&mut w, &task, &session);
    launcher_exited(&w, &task, &session, 1);
    assert_eq!(session_state(&w, &session), SessionState::Gone, "gone");
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
    let recap = w.store.latest_recap(task.id).unwrap().unwrap();
    assert_eq!(recap.kind, headwork_core::RecapKind::Interrupted, "recap");
    assert_eq!(
        w.store.ask(ask).unwrap().unwrap().state,
        headwork_core::AskState::Superseded,
        "ask superseded"
    );
    assert_eq!(count(&w, "machine-loss"), 0, "one is no machine loss");
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(count(&w, "auto-resume"), 1, "resumed");
    assert_eq!(state(&w, &task), TaskState::Spawning, "spawning");
}

#[test]
fn a_user_exit_then_a_clean_launcher_exit_is_not_resumed() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    session_end(&w, &task, &session, "prompt_input_exit");
    launcher_exited(&w, &task, &session, 0);
    assert_eq!(session_state(&w, &session), SessionState::Ended, "ended");
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "left to the user");
    assert_eq!(count(&w, "auto-resume"), 0);
}

#[test]
fn an_other_session_end_then_a_failing_exit_is_lost_and_resumed() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    session_end(&w, &task, &session, "other");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    launcher_exited(&w, &task, &session, 1);
    assert_eq!(session_state(&w, &session), SessionState::Gone, "gone");
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "resumed");
}

#[test]
fn launchers_that_lose_several_tasks_at_once_are_a_machine_loss() {
    let mut w = world();
    let mut lost = Vec::new();
    for slug in ["sand", "clay", "silt"] {
        let (task, session) = working(&mut w, slug);
        recent_auto_resume(&w, &task);
        lost.push((task, session));
    }
    for (task, session) in &lost {
        launcher_exited(&w, task, session, 1);
    }
    assert_eq!(count(&w, "machine-loss"), 1, "one covers all");
    let event = w
        .store
        .last_global_event("machine-loss")
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(event["cause"], "launchers-lost");
    for (task, _) in &lost {
        interrupted_for(&w, task, 100);
    }
    run_tick(&mut w);
    for (task, _) in &lost {
        assert_eq!(state(&w, task), TaskState::Spawning, "resumed after 60 s");
    }
}

#[test]
fn a_lead_is_resumed_before_its_part_and_a_part_waits_for_a_lead_that_is_not_back() {
    let mut w = world_extra(false, LEADS);
    let (lead, _) = working(&mut w, "plan");
    let (part, _) = working_part(&mut w, &lead, "part");
    close_pane(&w, &lead);
    close_pane(&w, &part);
    run_tick(&mut w);
    assert_eq!(state(&w, &lead), TaskState::Interrupted);
    assert_eq!(state(&w, &part), TaskState::Interrupted);
    interrupted_for(&w, &part, 700);
    interrupted_for(&w, &lead, 30);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &part),
        TaskState::Interrupted,
        "its lead is not back"
    );
    assert_eq!(count(&w, "auto-resume"), 0, "no trace");
    interrupted_for(&w, &lead, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &lead), TaskState::Spawning, "the lead first");
    assert_eq!(state(&w, &part), TaskState::Spawning, "then the part");
    let order: Vec<_> = auto_resume_events(&w).iter().map(|e| e.task_id).collect();
    assert_eq!(order, vec![Some(lead.id), Some(part.id)]);
}

#[test]
fn a_loss_is_reopened_after_a_minute_and_again_when_the_reopening_held_for_an_hour() {
    let mut w = world();
    let task = lost_task(&mut w, "sand");
    interrupted_for(&w, &task, 50);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "50 s is too soon");
    interrupted_for(&w, &task, 70);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "70 s settles");
    lose_again(&mut w, &task);
    interrupted_for(&w, &task, 100);
    reopened_before_loss(&w, &task, 3500);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "within an hour");
    reopened_before_loss(&w, &task, 3700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "after an hour");
    assert_eq!(count(&w, "auto-resume"), 2);
}

#[test]
fn a_session_stalled_for_hours_is_neither_ended_nor_restarted() {
    let mut w = world_with(true);
    let (task, session) = working(&mut w, "sand");
    let surface = stuck_surface(&w, &session);
    w.host.set_screen(&surface, "done for now\n> ");
    for minutes in [21, 20, 300, 300] {
        later(&w, minutes);
        run_tick(&mut w);
    }
    assert_eq!(state(&w, &task), TaskState::Working, "not failed");
    let current = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(current.id, session, "no new session");
    assert_eq!(current.state, SessionState::Live, "not ended");
    assert_eq!(w.store.task(task.id).unwrap().model, task.model, "no retry");
    assert!(
        !typed_into(&w, &surface.0)
            .iter()
            .any(|key| key.contains("/exit")),
        "{:?}",
        w.host.calls()
    );
}

fn world_off() -> World {
    world_extra(false, "")
}

#[test]
fn an_outbox_line_is_pushed_once_with_no_notice() {
    let mut w = world_off();
    let outbox = w.dir.path().join("studio-push-outbox.jsonl");
    w.config.machine.push_outbox = Some(outbox.display().to_string());
    std::fs::write(&outbox, outbox_line("a")).unwrap();
    run_tick(&mut w);
    assert_eq!(pushed(&w), 1, "the host notification is the delivery");
    assert_eq!(
        w.store
            .last_event_id_field("push-outbox-sent")
            .unwrap()
            .as_deref(),
        Some("a"),
        "the cursor moves"
    );
    run_tick(&mut w);
    assert_eq!(pushed(&w), 1, "not sent again");
}

fn running_epic_with_skipped_child(w: &mut World) -> (i64, i64) {
    use headwork_core::backlog::{
        BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, ItemKind, Target,
    };
    use headwork_store::{BacklogMove, ItemShape};
    let draft = BacklogDraft {
        project: "demo".to_owned(),
        section: None,
        text: "Stalled epic".to_owned(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: None,
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let shape = ItemShape {
        kind: Some(ItemKind::Epic),
        ..ItemShape::default()
    };
    let epic = w
        .store
        .add_backlog_item_shaped(&draft, Actor::User, BacklogActor::User, None, &shape)
        .unwrap()
        .id;
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(headwork_core::backlog::MoveVia::Spawn);
    w.store.move_backlog_item(epic, &start).unwrap();
    let child_draft = BacklogDraft {
        text: "Skipped piece".to_owned(),
        not_before: Some(headwork_core::backlog::BacklogDate::parse("2999-01-01").unwrap()),
        ..draft
    };
    let child_shape = ItemShape {
        parent: Some(epic),
        ..ItemShape::default()
    };
    let child = w
        .store
        .add_backlog_item_shaped(
            &child_draft,
            Actor::User,
            BacklogActor::User,
            None,
            &child_shape,
        )
        .unwrap()
        .id;
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "epic-child-skipped",
            &serde_json::json!({ "item": child, "epic": epic, "project": "other", "reason": "not in the epic's project" }),
        )
        .unwrap();
    (epic, child)
}

#[test]
fn a_skipped_epic_child_stands_as_a_finding_until_it_ends() {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    let (_, child) = running_epic_with_skipped_child(&mut w);
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::EpicChildStalled)
            .unwrap(),
        [format!("epic-child-stalled:{child}")]
    );
    let digest = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
    assert!(
        digest.render().contains(&format!("#{child} waits for you")),
        "the digest names the child: {}",
        digest.render()
    );
    let cancel = BacklogMove::new(Target::Cancelled, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(child, &cancel).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicChildStalled)
            .unwrap()
            .is_empty(),
        "swept once the child is cancelled"
    );
}

#[test]
fn a_skipped_child_of_an_epic_no_longer_running_raises_nothing() {
    use headwork_core::backlog::{BacklogActor, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    let (epic, _) = running_epic_with_skipped_child(&mut w);
    let done = BacklogMove::new(Target::Done, BacklogActor::Headwork, Actor::Tick, true);
    w.store.move_backlog_item(epic, &done).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::EpicChildStalled)
            .unwrap()
            .is_empty(),
        "nothing stands for an epic no longer running"
    );
}

#[test]
fn a_merged_task_linked_to_no_item_stays_open_with_a_tick_error_and_no_report() {
    let mut w = world();
    let task = merged(&mut w, "sand");
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "left open");
    assert_eq!(
        w.store.open_finding_keys(FindingId::TickError).unwrap(),
        ["tick-error:merged-grace-report:demo-sand"],
        "the error stands"
    );
}

#[test]
fn a_merged_task_refused_for_another_reason_gets_no_report_written() {
    let mut w = world();
    let ids = add_demo_items(&mut w, &["Sand"]);
    let task = merged(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    open_ask(&mut w, &task, &session.id);
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged, "the ask holds it");
    assert!(
        !w.store.report_sent(task.id).unwrap(),
        "no report written for a close that would be refused"
    );
}

#[test]
fn enforcing_closes_a_merged_task_the_same_way() {
    let mut w = world_with(true);
    let task = merged(&mut w, "sand");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    reported(&w, &task, &session.id);
    w.limits.merged_grace = 0;
    let report = run_tick(&mut w);
    assert_eq!(
        rules(&report)[0],
        (FindingId::MergedGrace, Status::Applied),
        "closing"
    );
    assert_ne!(state(&w, &task), TaskState::Merged, "left merged");
}

fn run_pass(w: &mut World, pass: Pass, cache: &mut TickCache) -> TickReport {
    let env = Env {
        home: &w.home,
        config: &w.config,
        host: &w.host,
        exe: Path::new("S:/bin/headwork.exe"),
        actor: Actor::Tick,
    };
    tick_pass(
        &mut w.store,
        &TickEnv {
            env: &env,
            git: &w.git,
            disks: &w.disks,
            temp: w.dir.path(),
            limits: w.limits,
            updates: &w.updates,
            watch: &w.watch,
            slots: &w.slots,
            also_acting: w.acting,
        },
        pass,
        cache,
    )
    .unwrap()
}

fn outside_calls(w: &World) -> u64 {
    u64::try_from(w.host.calls().len()).unwrap() + w.git.lookups()
}

#[test]
fn a_fast_pass_asks_the_host_and_github_nothing_and_leaves_the_slow_stages() {
    let mut w = world();
    let (task, _) = working(&mut w, "alpha");
    w.git.set("alpha", pr(PrState::Open));
    let mut cache = TickCache::default();
    run_pass(&mut w, Pass::Full, &mut cache);
    let after_full = state(&w, &task);
    let stamp = w.store.last_tick_age_s().unwrap();
    assert!(stamp.is_some(), "the full pass stamps the tick");
    let before = outside_calls(&w);
    run_pass(&mut w, Pass::Fast, &mut cache);
    assert_eq!(outside_calls(&w), before, "no host call and no lookup");
    assert_eq!(
        state(&w, &task),
        after_full,
        "the state is left as the full pass set it"
    );
}

#[test]
fn an_hour_of_fast_and_full_passes_calls_out_no_more_than_an_hour_of_full_ones() {
    let mut w = world();
    working(&mut w, "alpha");
    w.git.set("alpha", pr(PrState::Open));
    let begin = outside_calls(&w);
    for _ in 0..12 {
        run_tick(&mut w);
    }
    let every_five_minutes = outside_calls(&w) - begin;
    assert!(every_five_minutes > 0, "a full pass calls out at all");
    let begin = outside_calls(&w);
    let mut cache = TickCache::default();
    for minute in 0..60 {
        let pass = if minute % 5 == 0 {
            Pass::Full
        } else {
            Pass::Fast
        };
        run_pass(&mut w, pass, &mut cache);
    }
    let with_fast_passes = outside_calls(&w) - begin;
    assert!(
        with_fast_passes <= every_five_minutes,
        "after {with_fast_passes} against before {every_five_minutes}"
    );
}

fn session_ask(w: &mut World, task: &Task, session: &str) -> headwork_store::AskId {
    w.store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session.to_owned()),
                kind: headwork_core::AskKind::Question,
                question: "Review it now?".to_owned(),
                options: vec!["Yes".to_owned(), "No".to_owned()],
                header: None,
            },
            Actor::Hook,
        )
        .unwrap()
}

fn superseded_reasons(w: &World) -> Vec<String> {
    w.store
        .events(EventFilter {
            task: None,
            limit: 10_000,
        })
        .unwrap()
        .iter()
        .filter(|e| e.kind == "ask-superseded")
        .map(|e| e.data["reason"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_lost_session_supersedes_its_ask_and_the_resumed_task_is_not_blocked() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let ask = session_ask(&mut w, &task, &session);
    assert!(
        w.store.has_waiting_ask(task.id).unwrap(),
        "waits while alive"
    );
    close_pane(&w, &task);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted, "interrupted");
    assert_eq!(
        w.store.ask(ask).unwrap().unwrap().state,
        headwork_core::AskState::Superseded,
        "superseded"
    );
    assert_eq!(superseded_reasons(&w), ["session-lost"], "reason");
    let recap = w.store.latest_recap(task.id).unwrap().unwrap().body;
    assert!(
        recap.contains("- ask this again after the resume: Review it now? (options: "),
        "{recap}"
    );
    assert!(
        !w.store.has_waiting_ask(task.id).unwrap(),
        "close guard free"
    );
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Spawning, "resumed");
    assert!(!w.store.has_waiting_ask(task.id).unwrap(), "still free");
}

#[test]
fn the_tick_heals_an_ask_left_open_on_a_dead_session_but_not_the_current_one_or_a_topic_ask() {
    let mut w = world();
    let (task, old) = working(&mut w, "sand");
    let old_ask = session_ask(&mut w, &task, &old);
    w.store
        .set_session_state(&old, SessionState::Gone, Actor::Tick)
        .unwrap();
    assert!(
        w.store.open_ask_for_task(task.id).unwrap().is_some(),
        "the only session is the current one: the ask counts"
    );
    let new = "0b6c1d2e-0000-4000-8000-0000000000bb".to_owned();
    w.store
        .record_session(
            &headwork_store::NewSession {
                id: new.clone(),
                task_id: Some(task.id),
                role: headwork_core::Role::Worker,
                rc_name: "demo-sand".to_owned(),
                host: "fake".to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::Tick,
        )
        .unwrap();
    let live_ask = session_ask(&mut w, &task, &new);
    assert_eq!(
        w.store
            .open_ask_for_task(task.id)
            .unwrap()
            .map(|(id, _)| id),
        Some(live_ask.0),
        "the dead ask is skipped by the stuck reader"
    );
    assert_eq!(w.store.digest_asks().unwrap().len(), 1, "digest skips it");
    assert!(w.store.has_waiting_ask(task.id).unwrap(), "strict guard");
    let topic = w
        .store
        .open_topic_ask(
            task.id,
            "worktree",
            "Keep?",
            &["Keep".to_owned()],
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        w.store.supersede_dead_session_asks(Actor::Tick).unwrap(),
        1,
        "one swept"
    );
    assert_eq!(
        w.store.ask(old_ask).unwrap().unwrap().state,
        headwork_core::AskState::Superseded,
        "dead one"
    );
    assert_eq!(
        w.store.ask(live_ask).unwrap().unwrap().state,
        headwork_core::AskState::Open,
        "current one stays"
    );
    assert_eq!(
        w.store.ask(topic).unwrap().unwrap().state,
        headwork_core::AskState::Pending,
        "topic ask stays"
    );
    assert_eq!(
        w.store.supersede_dead_session_asks(Actor::Tick).unwrap(),
        0,
        "idempotent"
    );
}

#[test]
fn answer_refuses_a_live_sessions_ask_and_takes_a_gone_ones() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let ask = session_ask(&mut w, &task, &session);
    let env = env_as!(w, Actor::User);
    let refused = answer(&mut w.store, &env, ask, "1").unwrap_err();
    assert!(refused.to_string().contains("own dialog"), "{refused}");
    w.store
        .set_session_state(&session, SessionState::Gone, Actor::Tick)
        .unwrap();
    let report = answer(&mut w.store, &env, ask, "2").unwrap();
    assert_eq!(report.answer, "No", "answered");
    assert_eq!(
        report.session_gone.as_deref(),
        Some(session.as_str()),
        "says gone"
    );
}

#[test]
fn a_pause_marks_a_lost_task_interrupted_but_does_not_resume_it_until_dispatch_resumes() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    close_pane(&w, &task);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Interrupted,
        "lost sessions are still marked"
    );
    interrupted_for(&w, &task, 700);
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Interrupted,
        "not resumed while paused"
    );
    assert_eq!(count(&w, "auto-resume"), 0, "nothing logged");
    w.store.resume_dispatch(Actor::User).unwrap();
    run_tick(&mut w);
    assert_eq!(
        state(&w, &task),
        TaskState::Spawning,
        "resumed once dispatch runs"
    );
}

#[test]
fn a_pause_older_than_seven_days_stands_as_a_finding_until_dispatch_resumes() {
    let mut w = world();
    w.store.pause_dispatch(Some("freeze"), Actor::User).unwrap();
    let report = run_tick(&mut w);
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::DispatchPausedLong),
        "a fresh pause raises nothing"
    );
    sql_for(
        &w,
        "UPDATE machine SET dispatch_paused_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-8 days')",
    );
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::DispatchPausedLong, Status::Standing)),
        "{:?}",
        report.lines
    );
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::DispatchPausedLong)
            .unwrap(),
        ["dispatch-paused-long"]
    );
    w.store.resume_dispatch(Actor::User).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::DispatchPausedLong)
            .unwrap()
            .is_empty(),
        "resolved"
    );
}

const PR_URL: &str = "https://github.com/acme/demo/pull/7";

fn remark(id: &str, author: &str, body: &str) -> headwork_adapters::git::PrComment {
    plain_remark(id, author, &format!("agent: {body}"))
}

fn plain_remark(id: &str, author: &str, body: &str) -> headwork_adapters::git::PrComment {
    headwork_adapters::git::PrComment {
        id: id.to_owned(),
        database_id: Some(1),
        kind: headwork_core::pr_comments::CommentKind::Issue,
        thread_id: None,
        resolved: false,
        author: author.to_owned(),
        body: body.to_owned(),
        path: None,
        line: None,
        created_at: "2026-12-01T10:00:00Z".to_owned(),
        edited_at: None,
        review_id: None,
    }
}

#[test]
fn a_users_comment_is_recorded_and_counted_and_the_others_are_recorded_only() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    w.git.set_user("Ivan091");
    run_tick(&mut w);
    let pr_id = w.store.prs_to_poll(14).unwrap()[0].pr_id;
    w.store.mark_comment_own(pr_id, "IC_own").unwrap();
    w.git.set_comments(
        PR_URL,
        vec![
            remark("IC_user", "Ivan091", "please rename this"),
            remark("IC_marked", "Ivan091", "done\n<!-- headwork:agent -->"),
            remark("IC_bot", "github-actions[bot]", "coverage"),
            remark("IC_own", "Ivan091", "posted by headwork"),
            remark("IC_other", "stranger", "drive-by"),
        ],
    );
    let report = run_tick(&mut w);
    assert!(
        !rules(&report).contains(&(FindingId::TickError, Status::Standing)),
        "{:?}",
        report.lines
    );
    let counted = w.store.task_pr_comments(task.id, None).unwrap();
    assert_eq!(
        counted
            .iter()
            .map(|row| row.gh_id.as_str())
            .collect::<Vec<_>>(),
        ["IC_user"],
        "only the user's own plain comment counts"
    );
    assert_eq!(count(&w, "pr-comment-seen"), 1);
    run_tick(&mut w);
    assert_eq!(count(&w, "pr-comment-seen"), 1, "seen once");
    assert_eq!(w.git.comment_reads(PR_URL), 3, "read on every tick");
}

#[test]
fn a_comment_deleted_on_the_host_stops_holding_after_one_pass_and_a_failed_read_dismisses_nothing()
{
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    w.git.set_user("Ivan091");
    run_tick(&mut w);
    w.git.set_comments(
        PR_URL,
        vec![
            remark("IC_1", "Ivan091", "one"),
            remark("IC_2", "Ivan091", "two"),
        ],
    );
    run_tick(&mut w);
    assert_eq!(w.store.unanswered_pr_comments(task.id).unwrap().len(), 2);
    w.git.set_comments_down(true);
    run_tick(&mut w);
    assert_eq!(
        w.store.unanswered_pr_comments(task.id).unwrap().len(),
        2,
        "a failed read changes nothing"
    );
    w.git.set_comments_down(false);
    w.git
        .set_comments(PR_URL, vec![remark("IC_2", "Ivan091", "two")]);
    run_tick(&mut w);
    let left = w.store.unanswered_pr_comments(task.id).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].gh_id, "IC_2");
    assert_eq!(count(&w, "pr-comment-gone"), 1);
    w.git.set_comments(PR_URL, Vec::new());
    run_tick(&mut w);
    assert!(
        w.store.unanswered_pr_comments(task.id).unwrap().is_empty(),
        "nothing unanswered is left for the Stop hook or `done`"
    );
    w.git
        .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "one")]);
    run_tick(&mut w);
    assert_eq!(count(&w, "pr-comment-back"), 1);
    assert_eq!(w.store.unanswered_pr_comments(task.id).unwrap().len(), 1);
}

#[test]
fn the_configured_users_replace_the_signed_in_login() {
    let mut w = world_extra(false, "[pr_comments]\nusers = [\"reviewer\"]\n");
    let (task, _) = working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    w.git.set_user("Ivan091");
    run_tick(&mut w);
    w.git.set_comments(
        PR_URL,
        vec![
            remark("IC_1", "Ivan091", "mine"),
            remark("IC_2", "reviewer", "theirs"),
        ],
    );
    run_tick(&mut w);
    let counted = w.store.task_pr_comments(task.id, None).unwrap();
    assert_eq!(counted.len(), 1);
    assert_eq!(counted[0].author, "reviewer");
}

#[test]
fn a_merged_pull_request_past_the_window_is_not_read() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set_user("Ivan091");
    let mut merged = pr(PrState::Merged);
    merged.facts.merged_at = Some("2020-01-01T00:00:00Z".to_owned());
    w.git.set("sand", merged);
    w.git
        .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "late")]);
    run_tick(&mut w);
    run_tick(&mut w);
    assert_eq!(w.git.comment_reads(PR_URL), 0, "past the window");
    assert_eq!(w.store.task_pr_comments(task.id, None).unwrap().len(), 0);
}

#[test]
fn a_pull_request_merged_inside_the_window_is_still_read_whatever_its_task_state() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    w.git.set_user("Ivan091");
    w.git.set("sand", pr(PrState::Merged));
    w.git
        .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "after the merge")]);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Merged);
    assert_eq!(w.store.task_pr_comments(task.id, None).unwrap().len(), 1);
}

#[test]
fn a_failing_read_is_a_tick_error_and_clears_when_it_works_again() {
    let mut w = world();
    working(&mut w, "sand");
    w.git.set("sand", pr(PrState::Open));
    w.git.set_user("Ivan091");
    run_tick(&mut w);
    w.git.set_comments_down(true);
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::TickError, Status::Standing)),
        "{:?}",
        report.lines
    );
    w.git.set_comments_down(false);
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .iter()
            .all(|key| !key.contains("pr-comments")),
        "cleared"
    );
}

mod comment_lines {
    use super::*;

    const IDLE_SCREEN: &str = "────\n> \n────\n  ? for shortcuts";
    const BUSY_SCREEN: &str = "✻ Thinking… (esc to interrupt)\n────\n> \n────";

    fn comment_world() -> (World, Task, SurfaceId) {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        let surface = SurfaceId(
            w.store
                .session_of(task.id)
                .unwrap()
                .unwrap()
                .host_surface
                .unwrap(),
        );
        drop(session);
        run_tick(&mut w);
        (w, task, surface)
    }

    fn typed(w: &World) -> Vec<String> {
        w.host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("send ") && call.contains("headwork: PR #"))
            .collect()
    }

    #[test]
    fn an_unaddressed_comment_is_never_typed_and_holds_nothing_until_it_is_edited() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.git.set_comments(
            PR_URL,
            vec![
                plain_remark("IC_1", "Ivan091", "please rename this"),
                plain_remark("IC_2", "Ivan091", "agentic: not for the agent"),
            ],
        );
        run_tick(&mut w);
        run_tick(&mut w);
        assert!(typed(&w).is_empty(), "{:?}", typed(&w));
        assert_eq!(w.store.task_pr_comments(task.id, None).unwrap().len(), 0);
        assert_eq!(w.store.unanswered_pr_comments(task.id).unwrap().len(), 0);
        assert_eq!(w.store.digest_pr_comments(0).unwrap().len(), 0);
        for kind in [
            "pr-comment-seen",
            "pr-comment-held",
            "pr-comment-relaunch",
            "pr-comment-followup",
            "pr-comment-delivered",
        ] {
            assert_eq!(count(&w, kind), 0, "{kind}");
        }
        let listed = w.store.listed_pr_comments(None, true).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|row| row.skipped.as_deref())
                .collect::<Vec<_>>(),
            [Some("unaddressed"), Some("unaddressed")]
        );
        let mut edited = plain_remark("IC_1", "Ivan091", "agent: please rename this");
        edited.edited_at = Some("edit-1".to_owned());
        w.git.set_comments(
            PR_URL,
            vec![
                edited,
                plain_remark("IC_2", "Ivan091", "agentic: not for the agent"),
            ],
        );
        run_tick(&mut w);
        let counted = w.store.task_pr_comments(task.id, None).unwrap();
        assert_eq!(counted.len(), 1);
        assert_eq!(counted[0].gh_id, "IC_1");
        assert_eq!(typed(&w).len(), 1, "{:?}", typed(&w));
        assert_eq!(count(&w, "pr-comment-recounted"), 1);
    }

    #[test]
    fn a_new_comment_is_typed_into_an_idle_pane_once() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "please\nrename this")],
        );
        run_tick(&mut w);
        let id = w.store.task_pr_comments(task.id, None).unwrap()[0].id;
        let lines = typed(&w);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            lines[0],
            format!(
                "send {surface} headwork: PR #7 comment from Ivan091: agent: please rename this (pr_reply {id})"
            )
        );
        let calls = w.host.calls();
        let at = calls.iter().position(|call| *call == lines[0]).unwrap();
        assert_eq!(calls[at + 1], format!("send-key {surface} Enter"));
        assert_eq!(count(&w, "pr-comment-delivered"), 1);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "typed once");
    }

    #[test]
    fn a_busy_pane_is_left_alone_and_the_comment_waits() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, BUSY_SCREEN);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert!(typed(&w).is_empty(), "{:?}", typed(&w));
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
        assert_eq!(count(&w, "pr-comment-delivered"), 0);
        w.host.set_screen(&surface, IDLE_SCREEN);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "typed once the pane is idle");
    }

    #[test]
    fn a_pane_showing_a_suggestion_under_the_cursor_gets_the_line_typed() {
        let (mut w, _task, surface) = comment_world();
        w.host.set_screen_with_cursor(
            &surface,
            "────\n>\u{a0}close the task\n────\n  ? for shortcuts",
            1,
            2,
        );
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "typed");
        assert_eq!(count(&w, "pr-comment-delivered"), 1);
    }

    #[test]
    fn each_held_reason_logs_one_event_across_two_passes() {
        let screens = [
            (BUSY_SCREEN, "busy"),
            ("────\n> half typed\n────", "draft"),
            ("just output", "no-prompt"),
        ];
        for (screen, reason) in screens {
            let (mut w, task, surface) = comment_world();
            w.host.set_screen(&surface, screen);
            w.git
                .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
            run_tick(&mut w);
            run_tick(&mut w);
            assert!(typed(&w).is_empty(), "{reason}");
            assert_eq!(count(&w, "pr-comment-held"), 1, "{reason}");
            let held = w
                .store
                .last_task_event_data(task.id, "pr-comment-held")
                .unwrap()
                .unwrap();
            assert_eq!(held["reason"], reason, "reason");
            let facts = w.store.digest_pr_comments(0).unwrap();
            assert_eq!(facts[0].reason.as_deref(), Some(reason), "digest");
        }
    }

    #[test]
    fn a_new_comment_or_a_new_reason_logs_the_hold_again() {
        let (mut w, _task, surface) = comment_world();
        w.host.set_screen(&surface, BUSY_SCREEN);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "rename"),
                remark("IC_2", "Ivan091", "again"),
            ],
        );
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-held"), 2, "a new comment");
        w.host.set_screen(&surface, "────\n> half typed\n────");
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-held"), 3, "a new reason");
    }

    fn held_reason(w: &World, task: &Task) -> String {
        w.store
            .last_task_event_data(task.id, "pr-comment-held")
            .unwrap()
            .unwrap()["reason"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn sql(w: &World, statement: &str) {
        let conn = rusqlite::Connection::open(w.home.root().join("state.db")).unwrap();
        conn.execute_batch(statement).unwrap();
    }

    #[test]
    fn an_ended_session_holds_the_comment_as_session_ended() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, BUSY_SCREEN);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(held_reason(&w, &task), "busy", "first reason");
        sql(&w, "UPDATE sessions SET state = 'ended'");
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::Tick,
        };
        headwork::ops::pr_comments::type_new(&mut w.store, &env, Actor::Tick).unwrap();
        assert_eq!(held_reason(&w, &task), "session-ended", "reason");
        assert!(typed(&w).is_empty(), "nothing typed");
    }

    #[test]
    fn a_session_without_a_surface_holds_the_comment_as_no_surface() {
        let (mut w, task, _surface) = comment_world();
        sql(&w, "UPDATE sessions SET host_surface = NULL");
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(held_reason(&w, &task), "no-surface", "reason");
    }

    #[test]
    fn a_task_without_a_session_holds_the_comment_as_no_session() {
        let (mut w, task, _surface) = comment_world();
        sql(&w, "PRAGMA foreign_keys = OFF; DELETE FROM sessions;");
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(held_reason(&w, &task), "no-session", "reason");
    }

    #[test]
    fn the_trust_dialog_holds_the_comment_as_no_prompt() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(
            &surface,
            "Do you trust this folder?\n❯ 1. Yes, I trust this folder",
        );
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        let held = w
            .store
            .last_task_event_data(task.id, "pr-comment-held")
            .unwrap()
            .unwrap();
        assert_eq!(held["reason"], "no-prompt", "reason");
    }

    fn line_error(w: &World, task: &Task) -> bool {
        let session = w.store.session_of(task.id).unwrap().unwrap().id;
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .contains(&format!("tick-error:pr-comment-line:{session}"))
    }

    #[test]
    fn a_pane_that_refuses_text_keeps_the_comment_new_and_is_a_tick_error() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.host.fail_texts(&surface);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
        assert_eq!(count(&w, "pr-comment-delivered"), 0);
        assert!(line_error(&w, &task));
    }

    #[test]
    fn a_failed_enter_still_marks_the_comment_delivered_and_is_a_tick_error() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.host.fail_keys(&surface);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "the line was typed");
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 0);
        assert_eq!(count(&w, "pr-comment-delivered"), 1);
        assert!(line_error(&w, &task));
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "never typed twice");
    }

    #[test]
    fn a_pane_that_cannot_be_read_is_a_tick_error_and_the_comment_waits() {
        let (mut w, task, surface) = comment_world();
        w.host.fail_screen(&surface);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 0);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
        assert!(line_error(&w, &task));
    }

    #[test]
    fn a_typed_line_that_fails_for_one_task_still_types_the_next() {
        let (mut w, sand, first) = comment_world();
        let (clay, _) = working(&mut w, "clay");
        w.git.set("clay", second_pr(PrState::Open));
        run_tick(&mut w);
        let second = SurfaceId(surface_of(&w, &clay));
        w.host.set_screen(&first, BUSY_SCREEN);
        w.host.set_screen(&second, BUSY_SCREEN);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        w.git.set_comments(
            &second_pr(PrState::Open).url,
            vec![remark("IC_2", "Ivan091", "and here")],
        );
        run_tick(&mut w);
        assert_eq!(
            w.store.tasks_with_new_pr_comments().unwrap(),
            [sand.id, clay.id],
            "the failing task comes first"
        );
        w.host.set_screen(&first, IDLE_SCREEN);
        w.host.set_screen(&second, IDLE_SCREEN);
        corrupt_task(&w, &sand);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 1, "{:?}", typed(&w));
        assert_eq!(w.store.new_pr_comments(clay.id).unwrap().len(), 0);
        assert_eq!(w.store.new_pr_comments(sand.id).unwrap().len(), 1);
        assert_tick_error(&w, "pr-comment-line-task", &sand);
    }

    #[test]
    fn at_most_five_lines_are_typed_a_tick_and_the_rest_wait() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        let many = (0..7)
            .map(|n| remark(&format!("IC_{n}"), "Ivan091", &format!("note {n}")))
            .collect();
        w.git.set_comments(PR_URL, many);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 5);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 2);
    }

    #[test]
    fn a_task_without_a_live_session_gets_no_line() {
        let (mut w, task, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.store
            .set_session_state(
                &w.store.session_of(task.id).unwrap().unwrap().id,
                SessionState::Ended,
                Actor::Tick,
            )
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 0);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
    }

    #[test]
    fn a_comment_that_does_not_count_is_never_typed() {
        let (mut w, _, surface) = comment_world();
        w.host.set_screen(&surface, IDLE_SCREEN);
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "stranger", "hi"),
                remark("IC_2", "Ivan091", "done\n<!-- headwork:agent -->"),
            ],
        );
        run_tick(&mut w);
        assert_eq!(typed(&w).len(), 0);
    }
}

mod comment_sessions {
    use super::*;
    use headwork::ops::launch::{StartMode, first_prompt_with};
    use headwork_store::{BacklogFilter, TaskId};

    fn interrupted_from_review(extra: &str) -> (World, Task) {
        let mut w = world_extra(false, extra);
        let (task, session) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::InReview, "in review");
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Tick)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(
            state(&w, &task),
            TaskState::Interrupted,
            "ended by the user"
        );
        (w, task)
    }

    fn end_newest_session(w: &mut World, task: &Task) {
        let facts = SessionFacts {
            session_matches: true,
            launcher_alive: true,
        };
        w.store
            .transition(task.id, &Trigger::SessionStarted(facts), Actor::Worker)
            .unwrap();
        assert_eq!(state(w, task), TaskState::InReview, "back in review");
        let session = w.store.session_of(task.id).unwrap().unwrap().id;
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Tick)
            .unwrap();
        run_tick(w);
        assert_eq!(state(w, task), TaskState::Interrupted, "ended again");
    }

    fn pause() {
        std::thread::sleep(Duration::from_millis(25));
    }

    #[test]
    fn a_resume_prompt_names_the_undelivered_comments() {
        let mut w = world();
        let (task, _) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "please\nrename this")],
        );
        run_tick(&mut w);
        let rows = w.store.new_pr_comments(task.id).unwrap();
        assert_eq!(rows.len(), 1);
        let mode = StartMode::Fresh { crash: false };
        let prompt = first_prompt_with(&w.home, &task, mode, &rows);
        assert!(prompt.contains("PR #7 comment from Ivan091"), "{prompt}");
        assert!(prompt.contains("please rename this"), "{prompt}");
        assert!(
            prompt.contains(&format!("pr_reply {}", rows[0].id)),
            "{prompt}"
        );
        assert!(
            first_prompt_with(&w.home, &task, mode, &[])
                == headwork::ops::launch::first_prompt(&w.home, &task, mode),
            "no comments, no sentence"
        );
        assert!(
            !first_prompt_with(&w.home, &task, StartMode::New, &rows).contains("pr_reply"),
            "a new task has no comments to name"
        );
    }

    #[test]
    fn an_ended_in_review_session_is_relaunched_once_for_a_burst() {
        let (mut w, task) = interrupted_from_review("");
        let before = w.store.session_of(task.id).unwrap().unwrap().id;
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "rename"),
                remark("IC_2", "Ivan091", "and again"),
            ],
        );
        let report = run_tick(&mut w);
        assert!(
            !rules(&report).contains(&(FindingId::TickError, Status::Standing)),
            "{:?}",
            report.lines
        );
        assert_eq!(count(&w, "pr-comment-relaunch"), 1);
        let after = w.store.session_of(task.id).unwrap().unwrap();
        assert_ne!(after.id, before, "a new session");
        assert_eq!(state(&w, &task), TaskState::Spawning);
        assert!(
            panes_of(&w, &task).iter().any(|pane| pane
                .command
                .contains(&format!("--session {} --fresh", after.id))),
            "from the brief and the recap"
        );
        end_newest_session(&mut w, &task);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 1, "once per burst");
    }

    #[test]
    fn a_relaunch_that_fails_for_one_task_still_relaunches_the_next() {
        let (mut w, sand) = interrupted_from_review("");
        let (clay, session) = working(&mut w, "clay");
        w.git.set("clay", second_pr(PrState::Open));
        run_tick(&mut w);
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Tick)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(state(&w, &clay), TaskState::Interrupted);
        w.store
            .set_machine_mode(MachineMode::Parking, Actor::User)
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        w.git.set_comments(
            &second_pr(PrState::Open).url,
            vec![remark("IC_2", "Ivan091", "and here")],
        );
        run_tick(&mut w);
        assert_eq!(
            w.store.tasks_with_new_pr_comments().unwrap(),
            [sand.id, clay.id],
            "the failing task comes first"
        );
        corrupt_task(&w, &sand);
        w.store
            .set_machine_mode(MachineMode::Normal, Actor::User)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 1);
        assert_eq!(state(&w, &clay), TaskState::Spawning);
        assert_tick_error(&w, "pr-comment-relaunch-task", &sand);
    }

    #[test]
    fn a_later_burst_relaunches_again_up_to_the_daily_cap() {
        let (mut w, task) = interrupted_from_review("[pr_comments]\nrelaunch_per_day = 2\n");
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "one")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 1);
        for (n, want) in [(2, 2), (3, 2)] {
            end_newest_session(&mut w, &task);
            pause();
            let all: Vec<_> = (1..=n)
                .map(|k| remark(&format!("IC_{k}"), "Ivan091", &format!("burst {k}")))
                .collect();
            w.git.set_comments(PR_URL, all);
            run_tick(&mut w);
            assert_eq!(count(&w, "pr-comment-relaunch"), want, "burst {n}");
        }
    }

    #[test]
    fn a_dropped_task_is_not_relaunched() {
        let (mut w, task) = interrupted_from_review("");
        w.store
            .transition(task.id, &Trigger::Drop, Actor::User)
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
    }

    #[test]
    fn a_live_session_is_not_relaunched() {
        let mut w = world();
        let (task, _) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0);
        assert_eq!(w.store.new_pr_comments(task.id).unwrap().len(), 1);
    }

    fn closed_with_merged_pr(w: &mut World) -> Task {
        let task = closing_with(w, "sand", FAKE_PID_BASE);
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 7,
                    url: PR_URL,
                    state: "merged",
                },
                Actor::Tick,
            )
            .unwrap();
        w.git.set_user("Ivan091");
        run_tick(w);
        assert_eq!(state(w, &task), TaskState::Closed, "closed");
        task
    }

    fn items(w: &World) -> Vec<headwork_core::backlog::BacklogItem> {
        w.store.backlog_items(&BacklogFilter::default()).unwrap()
    }

    #[test]
    fn a_follow_up_for_a_pr_comment_plans_no_review() {
        let mut w = world_extra(
            false,
            "\n[leads]\nenabled = true\n\n[reviews]\nenabled = true\nlead_model = \"haiku\"\n",
        );
        closed_with_merged_pr(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "the retry is wrong")],
        );
        run_tick(&mut w);
        let filed = items(&w);
        assert_eq!(filed.len(), 1, "{filed:?}");
        assert_eq!(w.store.backlog_plan(filed[0].id).unwrap().review, Some(0));
        let linked = filed[0].task.clone().unwrap();
        assert_eq!(
            w.store.task(TaskId(linked.id)).unwrap().review_plan,
            None,
            "the follow-up task plans no review"
        );
    }

    #[test]
    fn a_comment_on_a_merged_pr_of_a_closed_task_starts_one_follow_up_and_asecond_goes_to_it() {
        let mut w = world();
        let old = closed_with_merged_pr(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "the retry is wrong")],
        );
        let report = run_tick(&mut w);
        assert!(
            !rules(&report).contains(&(FindingId::TickError, Status::Standing)),
            "{:?}",
            report.lines
        );
        assert_eq!(count(&w, "pr-comment-followup"), 1);
        let filed = items(&w);
        assert_eq!(filed.len(), 1, "{filed:?}");
        let item = &filed[0];
        assert!(item.draft.text.contains(PR_URL), "{}", item.draft.text);
        assert!(
            item.draft.text.contains("the retry is wrong"),
            "{}",
            item.draft.text
        );
        let linked = item.task.clone().unwrap();
        assert_ne!(linked.id, old.id.0, "a new task, not the closed one");
        assert_eq!(state(&w, &old), TaskState::Closed, "never reopened");
        let first = w.store.task_pr_comments(TaskId(linked.id), None).unwrap();
        assert_eq!(first.len(), 1, "the comment belongs to the new task");
        assert!(
            w.store.task_pr_comments(old.id, None).unwrap().is_empty(),
            "and no longer to the old one"
        );
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "the retry is wrong"),
                remark("IC_2", "Ivan091", "also the log line"),
            ],
        );
        run_tick(&mut w);
        assert_eq!(
            count(&w, "pr-comment-followup"),
            1,
            "one item per pull request"
        );
        assert_eq!(items(&w).len(), 1);
        let both = w.store.task_pr_comments(TaskId(linked.id), None).unwrap();
        assert_eq!(both.len(), 2, "the second comment goes to the same task");
    }

    #[test]
    fn no_follow_up_is_filed_for_a_closed_task_while_the_host_cannot_run() {
        let mut w = world();
        closed_with_merged_pr(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "the retry is wrong")],
        );
        let opened = w.host.calls().len();
        w.host.set_unrunnable(true);
        run_tick(&mut w);
        assert_eq!(items(&w).len(), 0, "no follow-up item");
        assert_eq!(count(&w, "pr-comment-followup"), 0);
        assert_eq!(w.host.calls().len(), opened, "nothing opened");
        assert_eq!(tick_error_keys(&w), ["tick-error:host"]);
        w.host.set_unrunnable(false);
        run_tick(&mut w);
        assert_eq!(
            count(&w, "pr-comment-followup"),
            1,
            "filed once the host runs"
        );
    }

    #[test]
    fn a_comment_on_a_pr_of_a_task_that_is_not_closed_files_nothing() {
        let mut w = world();
        let (task, _) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Merged));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "late")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-followup"), 0);
        assert_eq!(items(&w).len(), 0, "no follow-up item");
        assert_eq!(w.store.task_pr_comments(task.id, None).unwrap().len(), 1);
    }

    #[test]
    fn a_comment_waiting_longer_than_a_tick_shows_in_the_digest() {
        let (mut w, _) = interrupted_from_review("[pr_comments]\nrelaunch_per_day = 0\n");
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        let fresh = headwork::ops::digest::digest(&w.store, &w.config).unwrap();
        assert!(!fresh.render().contains("pr comment"), "{}", fresh.render());
        let facts = w.store.digest_pr_comments(0).unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].count, 1);
        assert_eq!(facts[0].task, "demo-sand");
        let facts = w.store.digest_pr_comments(1_000_000).unwrap();
        assert!(facts.is_empty(), "too young for a long delay");
    }

    #[test]
    fn a_relaunch_waits_for_a_normal_machine_and_for_the_session_to_be_the_users_to_end() {
        let (mut w, task) = interrupted_from_review("");
        w.store
            .set_machine_mode(MachineMode::Parking, Actor::User)
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0, "not while parking");
        assert_eq!(state(&w, &task), TaskState::Interrupted, "left as it was");
        w.store
            .set_machine_mode(MachineMode::Normal, Actor::User)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(
            count(&w, "pr-comment-relaunch"),
            1,
            "once the machine is normal"
        );
    }

    #[test]
    fn a_dropped_task_has_no_digest_line_either() {
        let (mut w, task) = interrupted_from_review("");
        w.store
            .transition(task.id, &Trigger::Drop, Actor::User)
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(w.store.digest_pr_comments(0).unwrap().len(), 0, "dropped");
    }

    #[test]
    fn the_launch_command_of_a_resumed_task_carries_its_comments() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename this")]);
        run_tick(&mut w);
        let rows = w.store.new_pr_comments(task.id).unwrap();
        let row = w.store.session(&session).unwrap().unwrap().0;
        let command = headwork::ops::launch::claude_command_with(
            &w.home,
            &w.config,
            &task,
            &row,
            (Path::new("S:/x"), Path::new("S:/bin/headwork.exe")),
            (StartMode::Fresh { crash: false }, &rows),
        )
        .unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter()
                .any(|arg| arg.contains("rename this") && arg.contains("pr_reply")),
            "{args:?}"
        );
    }

    #[test]
    fn a_routed_comment_belongs_to_the_follow_up_task_in_every_view() {
        let mut w = world();
        let old = closed_with_merged_pr(&mut w);
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "the retry is wrong")],
        );
        run_tick(&mut w);
        let linked = items(&w)[0].task.clone().unwrap();
        let new = TaskId(linked.id);
        assert_eq!(w.store.new_pr_comments(new).unwrap().len(), 1, "new");
        assert_eq!(
            w.store.unanswered_pr_comments(new).unwrap().len(),
            1,
            "unanswered"
        );
        assert_eq!(
            w.store.new_pr_comments_on(PR_URL, Some(new)).unwrap().len(),
            1,
            "by url"
        );
        assert_eq!(
            w.store
                .new_pr_comments_on(PR_URL, Some(old.id))
                .unwrap()
                .len(),
            0,
            "not the old"
        );
        assert_eq!(
            w.store.pr_comment_counts().unwrap().get(&new).unwrap().new,
            1,
            "counts"
        );
        assert_eq!(
            w.store.tasks_with_new_pr_comments().unwrap(),
            vec![new],
            "tasks"
        );
        let facts = w.store.digest_pr_comments(0).unwrap();
        assert_eq!(facts.len(), 1, "digest");
        assert_eq!(facts[0].task, linked.name, "digest names the new task");
        let row = w.store.new_pr_comments(new).unwrap().remove(0);
        assert_eq!(row.task, new, "the row's task is the routed one");
    }

    #[test]
    fn a_cancelled_follow_up_lets_a_later_comment_file_a_new_one() {
        let mut w = world();
        closed_with_merged_pr(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "first")]);
        run_tick(&mut w);
        let first = items(&w)[0].id;
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe: Path::new("S:/bin/headwork.exe"),
            actor: Actor::User,
        };
        headwork::ops::backlog::cancel(&mut w.store, &env, first, Some("not needed")).unwrap();
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "first"),
                remark("IC_2", "Ivan091", "second"),
            ],
        );
        run_tick(&mut w);
        assert_eq!(
            count(&w, "pr-comment-followup"),
            2,
            "a new item for the new comment"
        );
    }

    #[test]
    fn a_real_relaunch_starts_a_session_whose_command_carries_the_comments() {
        let (mut w, task) = interrupted_from_review("");
        let before = w.store.session_of(task.id).unwrap().unwrap().id;
        w.git.set_comments(
            PR_URL,
            vec![remark("IC_1", "Ivan091", "please rename this")],
        );
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 1, "relaunched");
        let session = w.store.session_of(task.id).unwrap().unwrap();
        assert_ne!(session.id, before, "a new session");
        let task = w.store.task(task.id).unwrap();
        let command = headwork::ops::launch::command_for(
            &w.home,
            &w.config,
            &w.store,
            &task,
            &session,
            (Path::new("S:/x"), Path::new("S:/bin/headwork.exe")),
            StartMode::Fresh { crash: false },
        )
        .unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.iter()
                .any(|arg| arg.contains("please rename this") && arg.contains("pr_reply")),
            "{args:?}"
        );
        let panes = w
            .host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("spawn ") && call.contains("demo/sand"))
            .count();
        assert_eq!(panes, 2, "the first pane and the relaunch pane");
    }

    #[test]
    fn no_relaunch_when_the_pull_request_is_no_longer_open() {
        let (mut w, task) = interrupted_from_review("");
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 7,
                    url: PR_URL,
                    state: "merged",
                },
                Actor::Tick,
            )
            .unwrap();
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "late")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0, "merged pull request");
        assert_eq!(state(&w, &task), TaskState::Interrupted, "left alone");
    }

    #[test]
    fn no_relaunch_for_a_task_that_was_not_in_review() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        w.git.set_user("Ivan091");
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 7,
                    url: PR_URL,
                    state: "open",
                },
                Actor::Tick,
            )
            .unwrap();
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Tick)
            .unwrap();
        run_tick(&mut w);
        assert_eq!(state(&w, &task), TaskState::Interrupted);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0, "it was working");
    }

    #[test]
    fn nothing_is_relaunched_or_filed_while_the_host_cannot_run() {
        let (mut w, task) = interrupted_from_review("");
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        w.host.set_unrunnable(true);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0, "the host cannot run");
        assert_eq!(state(&w, &task), TaskState::Interrupted, "not failed");
        w.host.set_unrunnable(false);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 1, "back up");
    }

    #[test]
    fn a_follow_up_whose_task_was_dropped_still_collects_the_comments_through_its_item() {
        let mut w = world();
        closed_with_merged_pr(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "first")]);
        run_tick(&mut w);
        let linked = items(&w)[0].task.clone().unwrap();
        w.store
            .transition(TaskId(linked.id), &Trigger::Drop, Actor::User)
            .unwrap();
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "first"),
                remark("IC_2", "Ivan091", "second"),
            ],
        );
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-followup"), 1, "no second item");
        let all = items(&w);
        assert_eq!(all.len(), 1, "one follow-up item");
        let current = all[0].task.clone().unwrap();
        assert!(current.is_live(), "the item has a live task again");
        let routed = w.store.task_pr_comments(TaskId(current.id), None).unwrap();
        assert_eq!(routed.len(), 2, "both comments follow the item's live task");
    }

    #[test]
    fn a_follow_up_that_cannot_start_is_not_made_anew_on_every_pass() {
        let mut w = world();
        closed_with_merged_pr(&mut w);
        w.config.projects.values_mut().for_each(|project| {
            project.worktree_new =
                headwork_core::config::WorktreeCommand::Command("exit 3".to_owned());
        });
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "first")]);
        let before = count(&w, "task-created");
        for _ in 0..3 {
            run_tick(&mut w);
        }
        assert_eq!(count(&w, "task-created"), before + 1, "one task");
        assert_eq!(count(&w, "pr-comment-followup"), 1, "one item");
        assert!(items(&w)[0].draft.status.block().is_some(), "blocked");
    }

    #[test]
    fn a_routed_comment_is_typed_into_the_pane_of_its_new_task_only() {
        const IDLE: &str = "────\n> \n────\n  ? for shortcuts";
        let mut w = world();
        let (old, _) = working(&mut w, "sand");
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        let (new, _) = working(&mut w, "silt");
        run_tick(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        w.host.set_screen(
            &SurfaceId(
                w.store
                    .session_of(old.id)
                    .unwrap()
                    .unwrap()
                    .host_surface
                    .unwrap(),
            ),
            "✻ Thinking… (esc to interrupt)\n────\n> \n────",
        );
        run_tick(&mut w);
        let rows = w.store.task_pr_comments(old.id, None).unwrap();
        assert_eq!(rows.len(), 1);
        w.store
            .route_pr_comments(&rows, new.id, Actor::Tick)
            .unwrap();
        let surface = SurfaceId(
            w.store
                .session_of(new.id)
                .unwrap()
                .unwrap()
                .host_surface
                .unwrap(),
        );
        w.host.set_screen(&surface, IDLE);
        run_tick(&mut w);
        let typed: Vec<String> = w
            .host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("send ") && call.contains("headwork: PR #"))
            .collect();
        assert_eq!(typed.len(), 1, "{typed:?}");
        assert!(
            typed[0].starts_with(&format!("send {surface} ")),
            "{typed:?}"
        );
    }

    #[test]
    fn a_review_task_is_never_relaunched_for_a_comment() {
        let mut w = world();
        let task = spawn_kind(&mut w, "sand", headwork_core::REVIEW_KIND, false);
        let child = sleeper();
        let pid = child.id();
        w.children.push(child);
        let session = start(&mut w, &task, pid, pid);
        w.git.set("sand", pr(PrState::Open));
        w.git.set_user("Ivan091");
        run_tick(&mut w);
        w.store
            .set_session_state(&session, SessionState::Ended, Actor::Tick)
            .unwrap();
        run_tick(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "rename")]);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-relaunch"), 0, "a review is no worker");
    }

    #[test]
    fn a_follow_up_whose_task_failed_is_respawned_with_its_item_and_keeps_the_comments() {
        let mut w = world();
        closed_with_merged_pr(&mut w);
        w.git
            .set_comments(PR_URL, vec![remark("IC_1", "Ivan091", "first")]);
        run_tick(&mut w);
        let linked = items(&w)[0].task.clone().unwrap();
        w.store
            .transition(TaskId(linked.id), &Trigger::LaunchFailed, Actor::Worker)
            .unwrap();
        w.git.set_comments(
            PR_URL,
            vec![
                remark("IC_1", "Ivan091", "first"),
                remark("IC_2", "Ivan091", "second"),
            ],
        );
        run_tick(&mut w);
        run_tick(&mut w);
        assert_eq!(count(&w, "pr-comment-followup"), 1, "no second item");
        assert_eq!(items(&w).len(), 1, "one item");
        let current = items(&w)[0].task.clone().unwrap();
        assert!(current.is_live(), "the item got a live task again");
        let routed = w.store.task_pr_comments(TaskId(current.id), None).unwrap();
        assert_eq!(routed.len(), 2, "both comments follow it");
    }
}

fn recent_auto_resume(w: &World, task: &Task) {
    w.store
        .append_event(
            Actor::Tick,
            Some(task.id),
            None,
            "auto-resume",
            &serde_json::json!({ "outcome": "fresh" }),
        )
        .unwrap();
}

#[test]
fn a_host_that_cannot_run_is_one_tick_error_and_loses_and_fails_no_task() {
    let mut w = world_with(true);
    w.limits.closing_grace = 0;
    let (first, _) = working(&mut w, "sand");
    let (second, _) = working(&mut w, "clay");
    let (third, _) = working(&mut w, "snow");
    let (fourth, _) = working(&mut w, "hail");
    close_pane(&w, &third);
    close_pane(&w, &fourth);
    run_tick(&mut w);
    for task in [&third, &fourth] {
        assert_eq!(state(&w, task), TaskState::Interrupted);
        interrupted_for(&w, task, 3600);
    }
    let spawning = [spawn_task(&mut w, "rain"), spawn_task(&mut w, "mist")];
    let child = sleeper();
    let lingering = child.id();
    w.children.push(child);
    let closing = [
        ("mud", lingering),
        ("dew", FAKE_PID_BASE),
        ("fog", FAKE_PID_BASE + 1),
    ]
    .map(|(slug, pid)| closing_with(&mut w, slug, pid));
    let losses = count(&w, "machine-loss");
    w.host.set_unrunnable(true);
    let report = run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::TickError).unwrap(),
        ["tick-error:host"]
    );
    let errors = rules(&report)
        .into_iter()
        .filter(|(rule, _)| *rule == FindingId::TickError)
        .count();
    assert_eq!(errors, 1, "{:?}", report.lines);
    assert_eq!(state(&w, &first), TaskState::Working);
    assert_eq!(state(&w, &second), TaskState::Working);
    for task in [&third, &fourth] {
        assert_eq!(state(&w, task), TaskState::Interrupted, "not failed");
    }
    for task in &spawning {
        assert_eq!(state(&w, task), TaskState::Spawning);
    }
    for task in &closing {
        assert_ne!(state(&w, task), TaskState::Failed);
    }
    assert_eq!(count(&w, "machine-loss"), losses, "none added");
    w.host.set_unrunnable(false);
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .is_empty(),
        "cleared once the host runs"
    );
    for task in [&third, &fourth] {
        assert_eq!(state(&w, task), TaskState::Spawning, "resumed then");
    }
}

#[test]
fn queued_tasks_stay_queued_while_the_host_cannot_run() {
    let mut w = world();
    let queued = ["sand", "clay", "snow"].map(|slug| queued_task(&mut w, slug, None));
    w.host.set_unrunnable(true);
    let report = run_tick(&mut w);
    for task in &queued {
        assert_eq!(state(&w, task), TaskState::Queued);
    }
    assert_eq!(tick_error_keys(&w), ["tick-error:host"]);
    let errors = rules(&report)
        .into_iter()
        .filter(|(rule, _)| *rule == FindingId::TickError)
        .count();
    assert_eq!(errors, 1, "{:?}", report.lines);
    w.host.set_unrunnable(false);
    run_tick(&mut w);
    assert_eq!(state(&w, &queued[0]), TaskState::Spawning);
    assert!(tick_error_keys(&w).is_empty(), "cleared once the host runs");
}

#[test]
fn local_evidence_still_marks_a_task_lost_while_the_host_cannot_run() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Tick)
        .unwrap();
    w.host.set_unrunnable(true);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Interrupted);
}

#[test]
fn two_tasks_lost_in_one_pass_are_a_machine_loss_and_both_resume_after_a_minute() {
    let mut w = world();
    let (first, _) = working(&mut w, "sand");
    let (second, _) = working(&mut w, "clay");
    for task in [&first, &second] {
        recent_auto_resume(&w, task);
        close_pane(&w, task);
    }
    run_tick(&mut w);
    assert_eq!(count(&w, "machine-loss"), 1, "two lost");
    run_tick(&mut w);
    assert_eq!(state(&w, &first), TaskState::Interrupted, "settling");
    interrupted_for(&w, &first, 100);
    interrupted_for(&w, &second, 100);
    run_tick(&mut w);
    assert_eq!(state(&w, &first), TaskState::Spawning, "first resumed");
    assert_eq!(state(&w, &second), TaskState::Spawning, "second resumed");
}

#[test]
fn a_session_the_user_ended_is_not_resumed_after_a_machine_loss() {
    let mut w = world();
    let (ended, session) = working(&mut w, "sand");
    w.store
        .set_session_state(&session, SessionState::Ended, Actor::Hook)
        .unwrap();
    let (lost, _) = working(&mut w, "clay");
    close_pane(&w, &lost);
    run_tick(&mut w);
    assert_eq!(count(&w, "machine-loss"), 1, "two interrupted");
    interrupted_for(&w, &ended, 100);
    interrupted_for(&w, &lost, 100);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &ended),
        TaskState::Interrupted,
        "left to the user"
    );
    assert_eq!(
        state(&w, &lost),
        TaskState::Spawning,
        "the lost one resumes"
    );
}

/// Lets `minutes` pass: everything the store holds about sessions, events and findings becomes that much older.
fn later(w: &World, minutes: u32) {
    let shift = format!("'-{minutes} minutes'");
    let old =
        |column: &str| format!("{column} = strftime('%Y-%m-%dT%H:%M:%fZ', {column}, {shift})");
    let stall = |field: &str| {
        format!(
            "UPDATE findings SET detail = json_set(detail, '$.stall.{field}', json_extract(detail, '$.stall.{field}') - {})
             WHERE json_extract(detail, '$.stall.{field}') IS NOT NULL;",
            u64::from(minutes) * 60
        )
    };
    db(w)
        .execute_batch(&format!(
            "UPDATE sessions SET {}; UPDATE events SET {}; UPDATE findings SET {}; {} {} {} {}",
            old("last_event_at"),
            old("at"),
            old("first_at"),
            stall("since_s"),
            stall("waits_since_s"),
            stall("line_at_s"),
            stall("told_at_s"),
        ))
        .unwrap();
}

mod quiet_stage {
    use super::*;
    use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogOwner, MoveVia, Target};
    use headwork_core::{ChecksState, Mergeable, PrFacts};
    use headwork_store::BacklogMove;

    const IDLE_SCREEN: &str = "────\n> \n────\n  ? for shortcuts";
    const BUSY_SCREEN: &str = "✻ Thinking… (esc to interrupt)\n────\n> \n────";
    const DIALOG_SCREEN: &str = "Which one?\n❯ 1. Yes\n  2. No\nEnter to select · Esc to cancel";
    const DRAFT_SCREEN: &str = "────\n> half typed\n────";
    const PR_URL: &str = "https://github.com/acme/demo/pull/9";
    const CARRY_ON: &str = "headwork: you stopped with nothing running and no ask open: carry on, ask with AskUserQuestion, or call done.";

    fn quiet_session(w: &mut World, slug: &str) -> (Task, String, SurfaceId) {
        let (task, session) = working(w, slug);
        let surface = stuck_surface(w, &session);
        w.host.set_screen(&surface, IDLE_SCREEN);
        (task, session, surface)
    }

    const NEXT_CYCLE: &str = "headwork: start the next cycle of your loop";

    fn make_loop(w: &mut World, task: &Task) {
        make_keep(w, task);
        sql_for(
            w,
            &format!(
                "UPDATE tasks SET loop_goal = 'fewer spawns' WHERE id = {}",
                task.id.0
            ),
        );
        let limits = w.config.loop_limits.clone();
        if w.store
            .loop_turn(task.id, &limits)
            .is_ok_and(|turn| turn.is_some())
        {
            return;
        }
        let draft = BacklogDraft {
            owner: BacklogOwner::Agent,
            ..BacklogDraft::from_line("demo", "Improve")
        };
        let item = w.store.add_backlog_item(&draft, Actor::User).unwrap().id;
        let link = BacklogMove {
            link: Some(task.id),
            ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
                .with_via(MoveVia::Spawn)
        };
        w.store.move_backlog_item(item, &link).unwrap();
        let turn = w.store.loop_turn(task.id, &limits).unwrap();
        assert!(turn.is_some(), "a loop");
    }

    #[test]
    fn an_idle_loop_is_told_to_start_its_next_cycle_also_after_a_merged_one() {
        for state in ["working", "merged"] {
            let mut w = world();
            let (task, _, surface) = quiet_session(&mut w, "sand");
            make_loop(&mut w, &task);
            if state == "merged" {
                open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable);
                sql_for(&w, "UPDATE prs SET state = 'merged'");
                set_state(&w, &task, state);
            }
            after(&mut w, 21);
            run_tick(&mut w);
            let lines = typed(&w, &surface);
            assert_eq!(lines.len(), 1, "{state}: {lines:?}");
            assert!(lines[0].starts_with(NEXT_CYCLE), "{state}: {lines:?}");
        }
    }

    #[test]
    fn a_loop_takes_a_finished_review_only_from_its_open_cycle() {
        for (requested, line) in [
            ("-2 hours", "cycle 1 of your loop"),
            ("+0 seconds", "review 1 finished"),
        ] {
            let mut w = world();
            let (task, _, surface) = quiet_session(&mut w, "sand");
            make_loop(&mut w, &task);
            sql_for(
                &w,
                &format!(
                    "INSERT INTO loop_cycles (task_id, item_id, n, started_at, pick, why)
                     SELECT {0}, (SELECT id FROM backlog_items ORDER BY id DESC LIMIT 1), 1, \
                            strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 hour'), 'p', 'w'",
                    task.id.0
                ),
            );
            sql_for(
                &w,
                &format!(
                    "INSERT INTO reviews (task_id, flow, level, state, requested_at) \
                     VALUES ({}, 'code', 1, 'done', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '{requested}'))",
                    task.id.0
                ),
            );
            open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable);
            after(&mut w, 21);
            run_tick(&mut w);
            let lines = typed(&w, &surface);
            assert_eq!(lines.len(), 1, "{requested}: {lines:?}");
            assert!(lines[0].contains(line), "{requested}: {lines:?}");
        }
    }

    #[test]
    fn a_loop_told_three_times_with_no_cycle_moving_gets_no_further_line() {
        let mut w = world();
        let (task, _, surface) = quiet_session(&mut w, "sand");
        make_loop(&mut w, &task);
        sql_for(
            &w,
            &format!(
                "INSERT INTO events (at, actor, task_id, type, data)
                 SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), 'tick', {}, 'nudge', '{{\"cause\":\"next-cycle\"}}'
                 FROM (VALUES (1), (2), (3))",
                task.id.0
            ),
        );
        after(&mut w, 21);
        run_tick(&mut w);
        let lines = typed(&w, &surface);
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn no_next_cycle_line_for_a_plain_standing_task_a_pause_or_an_open_pull_request() {
        for case in ["standing", "paused", "open-pr"] {
            let mut w = world();
            let (task, _, surface) = quiet_session(&mut w, "sand");
            if case == "standing" {
                make_keep(&w, &task);
            } else {
                make_loop(&mut w, &task);
            }
            match case {
                "paused" => {
                    headwork::ops::dispatch::pause(&mut w.store, None, Actor::User).unwrap();
                }
                "open-pr" => open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable),
                _ => {}
            }
            after(&mut w, 21);
            run_tick(&mut w);
            let lines = typed(&w, &surface);
            assert!(lines.is_empty(), "{case}: {lines:?}");
        }
    }

    #[test]
    fn a_quiet_look_that_fails_for_one_task_still_looks_at_the_next() {
        let mut w = world();
        let (sand, first, _) = quiet_session(&mut w, "sand");
        let (_, second, _) = quiet_session(&mut w, "rock");
        sql_for(
            &w,
            &format!("UPDATE sessions SET claude_pid = -1 WHERE id = '{first}'"),
        );
        after(&mut w, 41);
        after(&mut w, 1);
        let keys = w.store.open_finding_keys(FindingId::Stuck).unwrap();
        assert!(
            keys.contains(&headwork_store::stuck_key(&second)),
            "{keys:?}"
        );
        assert_tick_error(&w, "quiet", &sand);
    }

    fn after(w: &mut World, minutes: u32) {
        later(w, minutes);
        run_tick(w);
    }

    fn typed(w: &World, surface: &SurfaceId) -> Vec<String> {
        let start = format!("send {surface} ");
        w.host
            .calls()
            .into_iter()
            .filter_map(|call| call.strip_prefix(&start).map(str::to_owned))
            .collect()
    }

    fn pushes(w: &World, task: &Task) -> Vec<String> {
        let name = task.name.to_string();
        w.host
            .calls()
            .into_iter()
            .filter_map(|call| call.strip_prefix("notify ").map(str::to_owned))
            .filter(|text| text.contains(&format!("{name} has been quiet")))
            .collect()
    }

    fn set_state(w: &World, task: &Task, state: &str) {
        db(w)
            .execute(
                "UPDATE tasks SET state = ?1 WHERE id = ?2",
                rusqlite::params![state, task.id.0],
            )
            .unwrap();
    }

    fn open_pr(w: &mut World, task: &Task, checks: ChecksState, mergeable: Mergeable) {
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 9,
                    url: PR_URL,
                    state: "open",
                },
                Actor::Worker,
            )
            .unwrap();
        let facts = PrFacts {
            checks,
            mergeable,
            ..PrFacts::default()
        };
        w.store.record_pr_facts(task.id, PR_URL, &facts).unwrap();
    }

    fn hook_event(w: &World, task: &Task, session: &str, kind: &str, data: &serde_json::Value) {
        w.store.touch_session(session).unwrap();
        w.store
            .append_event(Actor::Hook, Some(task.id), Some(session), kind, data)
            .unwrap();
    }

    /// What the hooks record of a turn that answers headwork's line in text alone.
    fn answer_in_text(w: &mut World, task: &Task, session: &str) {
        hook_event(
            w,
            task,
            session,
            "prompt",
            &serde_json::json!({ "notification": true, "neutral": true }),
        );
        w.store
            .set_session_idle(session, false, Actor::Hook)
            .unwrap();
        hook_event(w, task, session, "turn-stopped", &serde_json::json!({}));
    }

    fn open_stalls(w: &World) -> usize {
        w.store.open_finding_keys(FindingId::Stuck).unwrap().len()
    }

    fn word_of(w: &World, session: &str) -> String {
        let detail = w
            .store
            .finding_detail(&format!("stuck:{session}"))
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        detail["word"].as_str().unwrap().to_owned()
    }

    fn request_review(w: &mut World, task: &Task, state: &str, part: Option<&Task>) {
        let review = w
            .store
            .request_review(
                task.id,
                "code",
                headwork_core::review::Level::Standard,
                "",
                Actor::User,
            )
            .unwrap();
        if let Some(part) = part {
            w.store
                .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
                .unwrap();
        }
        set_review_state(w, state);
    }

    #[test]
    fn a_worker_that_can_act_gets_one_line_at_20_minutes_and_one_push_at_40() {
        for (case, state, line, why) in [
            (
                "nothing pending",
                "working",
                "carry on, ask with AskUserQuestion, or call done",
                "ended its turn with nothing pending; next: tell it what to do, or close it",
            ),
            (
                "failing",
                "working",
                "PR #9 has failing checks",
                "PR #9 has failing checks; next: read the failing checks",
            ),
            (
                "failing",
                "in_review",
                "PR #9 has failing checks",
                "PR #9 has failing checks; next: read the failing checks",
            ),
            (
                "conflicting",
                "in_review",
                "PR #9 conflicts with its base",
                "PR #9 conflicts with its base; next: rebase",
            ),
            (
                "open",
                "in_review",
                "PR #9 is open, so wait for headwork wait --checks 9",
                "PR #9 is open; next: merge it, or ask for the merge",
            ),
        ] {
            let mut w = world();
            let (task, session, surface) = quiet_session(&mut w, "sand");
            match case {
                "failing" => open_pr(&mut w, &task, ChecksState::Failing, Mergeable::Mergeable),
                "conflicting" => {
                    open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Conflicting);
                }
                "open" => open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable),
                _ => {}
            }
            set_state(&w, &task, state);
            after(&mut w, 19);
            assert!(typed(&w, &surface).is_empty(), "{case}: 19 minutes");
            after(&mut w, 2);
            run_tick(&mut w);
            let lines = typed(&w, &surface);
            assert_eq!(lines.len(), 1, "{case}: {lines:?}");
            assert!(lines[0].starts_with("headwork: "), "{case}: {lines:?}");
            assert!(lines[0].contains(line), "{case}: {lines:?}");
            assert!(
                w.host
                    .calls()
                    .contains(&format!("send-key {surface} Enter")),
                "{case}"
            );
            assert_eq!(count(&w, "nudge"), 1, "{case}: logged");
            after(&mut w, 18);
            assert!(pushes(&w, &task).is_empty(), "{case}: 39 minutes");
            assert!(!idle_marked(&w, &session), "{case}: keeps its place");
            after(&mut w, 2);
            run_tick(&mut w);
            let told = pushes(&w, &task);
            assert_eq!(told.len(), 1, "{case}: {told:?}");
            assert!(told[0].contains(why), "{case}: {told:?}");
            assert!(told[0].contains("for 41 min"), "{case}: {told:?}");
            assert!(idle_marked(&w, &session), "{case}: its place is freed");
            assert_eq!(typed(&w, &surface).len(), 1, "{case}: one line");
            after(&mut w, 5 * 60 + 58);
            assert_eq!(pushes(&w, &task).len(), 1, "{case}: not yet again");
            after(&mut w, 3);
            run_tick(&mut w);
            let told = pushes(&w, &task);
            assert_eq!(told.len(), 2, "{case}: {told:?}");
            assert!(told[1].starts_with("Still open: "), "{case}: {told:?}");
            assert_eq!(typed(&w, &surface).len(), 1, "{case}: still one line");
        }
    }

    #[test]
    fn a_dialog_a_draft_and_a_frozen_turn_get_no_line_but_the_push() {
        for screen in [DIALOG_SCREEN, DRAFT_SCREEN, BUSY_SCREEN, "plain output"] {
            let mut w = world();
            let (task, session, surface) = quiet_session(&mut w, "sand");
            w.host.set_screen(&surface, screen);
            after(&mut w, 21);
            after(&mut w, 5);
            after(&mut w, 13);
            assert!(pushes(&w, &task).is_empty(), "{screen}: 39 minutes");
            after(&mut w, 2);
            run_tick(&mut w);
            assert!(typed(&w, &surface).is_empty(), "{screen}");
            assert_eq!(pushes(&w, &task).len(), 1, "{screen}: {:?}", w.host.calls());
            assert!(idle_marked(&w, &session), "{screen}: freed");
            w.host.set_screen(&surface, IDLE_SCREEN);
            run_tick(&mut w);
            run_tick(&mut w);
            assert_eq!(
                typed(&w, &surface),
                [CARRY_ON],
                "{screen}: once it can take a line"
            );
        }
    }

    #[test]
    fn a_turn_whose_screen_changes_is_not_told_about() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        for minute in 0..12 {
            w.host
                .set_screen(&surface, &format!("{BUSY_SCREEN}\n{minute}"));
            after(&mut w, 5);
        }
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        assert_eq!(open_stalls(&w), 0, "no stall");
        assert!(!idle_marked(&w, &session), "keeps its place");
    }

    #[test]
    fn a_waiting_mark_stops_the_line_but_not_the_push() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        w.store
            .set_session_waiting(&session, true, Actor::Hook)
            .unwrap();
        w.slots.set_shell(false);
        later(&w, 21);
        let marked = w.store.session_waiting_marked(&session).unwrap();
        run_tick(&mut w);
        assert!(marked, "the mark stood when the stage looked");
        assert!(typed(&w, &surface).is_empty(), "{:?}", w.host.calls());
        w.store
            .set_session_waiting(&session, true, Actor::Hook)
            .unwrap();
        after(&mut w, 20);
        assert!(typed(&w, &surface).is_empty(), "{:?}", w.host.calls());
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn an_enter_failure_counts_as_typed_and_is_a_tick_error() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        w.host.fail_keys(&surface);
        after(&mut w, 21);
        let errors = w.store.open_finding_keys(FindingId::TickError).unwrap();
        assert!(
            errors.contains(&format!("tick-error:quiet-line:{session}")),
            "{errors:?}"
        );
        for _ in 0..3 {
            after(&mut w, 5);
        }
        assert_eq!(typed(&w, &surface), [CARRY_ON], "typed once");
        assert_eq!(count(&w, "nudge"), 1, "one event");
        after(&mut w, 5);
        assert_eq!(pushes(&w, &task).len(), 1, "the push still comes");
    }

    #[test]
    fn a_line_the_pane_refused_is_tried_again() {
        let mut w = world();
        let (_, session, surface) = quiet_session(&mut w, "sand");
        w.host.fail_texts(&surface);
        after(&mut w, 21);
        let refused = typed(&w, &surface).len();
        assert_eq!(count(&w, "nudge"), 0, "not typed");
        assert!(
            w.store
                .open_finding_keys(FindingId::TickError)
                .unwrap()
                .contains(&format!("tick-error:quiet-line:{session}")),
        );
        w.host.heal_texts(&surface);
        run_tick(&mut w);
        run_tick(&mut w);
        assert_eq!(typed(&w, &surface).len(), refused + 1, "typed once more");
        assert_eq!(count(&w, "nudge"), 1, "one event");
    }

    #[test]
    fn an_answer_in_text_does_not_restart_the_clock_and_a_move_does() {
        for (case, kind, data) in [
            ("text", "", serde_json::json!({})),
            (
                "tool",
                "tool-used",
                serde_json::json!({ "tool": "SendMessage" }),
            ),
            (
                "first tool",
                "tool-pre",
                serde_json::json!({ "tool": "Edit" }),
            ),
            (
                "user",
                "prompt",
                serde_json::json!({ "notification": false, "neutral": false }),
            ),
        ] {
            let mut w = world();
            let (task, session, surface) = quiet_session(&mut w, "sand");
            after(&mut w, 21);
            assert_eq!(typed(&w, &surface).len(), 1, "{case}");
            answer_in_text(&mut w, &task, &session);
            if !kind.is_empty() {
                hook_event(&w, &task, &session, kind, &data);
            }
            run_tick(&mut w);
            let moved = case != "text";
            assert_eq!(open_stalls(&w), usize::from(!moved), "{case}");
            after(&mut w, 20);
            assert_eq!(
                pushes(&w, &task).len(),
                usize::from(!moved),
                "{case}: {:?}",
                w.host.calls()
            );
            run_tick(&mut w);
            assert_eq!(
                typed(&w, &surface).len(),
                1 + usize::from(moved),
                "{case}: a new stall gets a new line"
            );
        }
    }

    fn waiting(w: &mut World, case: &str) -> (Task, String, Option<(String, Child)>) {
        let (task, session, _) = quiet_session(w, "sand");
        match case {
            "background-wait" => w
                .store
                .append_event(
                    Actor::Hook,
                    Some(task.id),
                    Some(&session),
                    "tool-used",
                    &serde_json::json!({ "tool": "Bash", "background": true, "key": "b9" }),
                )
                .unwrap(),
            "own-job" => {
                let child = register_job(w, &task, &session, None);
                return (task, session, Some((String::new(), child)));
            }
            "open-ask" => open_ask(w, &task, &session),
            "live-part" => {
                working_part(w, &task, "part");
            }
            "review-running" | "review-finished" => {
                let (part, _) = working_part(w, &task, "part");
                let state = if case == "review-running" {
                    "running"
                } else {
                    "done"
                };
                request_review(w, &task, state, Some(&part));
            }
            _ => {
                let (part, part_session) = working_part(w, &task, "part");
                request_review(w, &task, "delivered", Some(&part));
                let surface = stuck_surface(w, &part_session);
                w.host.set_screen(&surface, IDLE_SCREEN);
                return (part, part_session, None);
            }
        }
        (task, session, None)
    }

    #[test]
    fn a_worker_that_waits_is_told_about_after_six_hours_and_never_for_its_job_or_an_ask() {
        for (case, told_after) in [
            ("background-wait", true),
            ("live-part", true),
            ("review-running", true),
            ("review-finished", true),
            ("reviewer-waits", true),
            ("own-job", false),
            ("open-ask", false),
        ] {
            let mut w = world_extra(false, LEADS);
            let (task, session, job) = waiting(&mut w, case);
            let surface = stuck_surface(&w, &session);
            let others: Vec<String> = db(&w)
                .prepare("SELECT id FROM sessions WHERE id <> ?1")
                .unwrap()
                .query_map([&session], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let pass = |w: &mut World, minutes: u32| {
                later(w, minutes);
                for other in &others {
                    w.store.touch_session(other).unwrap();
                }
                run_tick(w);
            };
            pass(&mut w, 21);
            pass(&mut w, 20);
            assert_eq!(word_of(&w, &session), case);
            assert!(pushes(&w, &task).is_empty(), "{case}: 41 minutes");
            assert!(!idle_marked(&w, &session), "{case}: keeps its place");
            pass(&mut w, 5 * 60 + 18);
            assert!(pushes(&w, &task).is_empty(), "{case}: 5 h 59");
            pass(&mut w, 2);
            pass(&mut w, 0);
            assert_eq!(
                pushes(&w, &task).len(),
                usize::from(told_after),
                "{case}: {:?}",
                w.host.calls()
            );
            pass(&mut w, 6 * 60 + 1);
            assert_eq!(
                pushes(&w, &task).len(),
                2 * usize::from(told_after),
                "{case}: every six hours"
            );
            assert!(typed(&w, &surface).is_empty(), "{case}: no line");
            if let Some((_, child)) = job {
                common::end(child);
            }
        }
    }

    #[test]
    fn a_worker_whose_long_wait_ends_gets_its_line_and_its_push_on_a_new_clock() {
        let mut w = world();
        let (task, session, job) = waiting(&mut w, "own-job");
        let surface = stuck_surface(&w, &session);
        after(&mut w, 21);
        after(&mut w, 120);
        common::end(job.unwrap().1);
        run_tick(&mut w);
        run_tick(&mut w);
        assert_eq!(word_of(&w, &session), "job-ended");
        assert!(typed(&w, &surface).is_empty(), "{:?}", w.host.calls());
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        after(&mut w, 21);
        assert_eq!(typed(&w, &surface).len(), 1, "{:?}", w.host.calls());
        after(&mut w, 20);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn a_keep_task_is_left_alone_but_told_about_failing_checks() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        make_keep(&w, &task);
        after(&mut w, 21);
        after(&mut w, 600);
        open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable);
        after(&mut w, 600);
        assert!(typed(&w, &surface).is_empty(), "{:?}", w.host.calls());
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        assert_eq!(open_stalls(&w), 0, "no finding");
        open_pr(&mut w, &task, ChecksState::Failing, Mergeable::Mergeable);
        run_tick(&mut w);
        assert_eq!(typed(&w, &surface).len(), 1, "{:?}", w.host.calls());
        assert!(pushes(&w, &task).is_empty(), "the line comes first");
        after(&mut w, 21);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
        assert!(!idle_marked(&w, &session), "keeps its place");
    }

    #[test]
    fn the_place_is_freed_at_40_minutes_and_taken_back_by_the_next_hook() {
        for state in ["working", "in_review", "merged"] {
            let mut w = world();
            let (task, session, _) = quiet_session(&mut w, "sand");
            set_state(&w, &task, state);
            after(&mut w, 21);
            after(&mut w, 18);
            assert!(!idle_marked(&w, &session), "{state}: 39 minutes");
            after(&mut w, 2);
            run_tick(&mut w);
            assert!(idle_marked(&w, &session), "{state}: freed");
            assert_eq!(live_and_waiting(&w), (0, 1), "{state}");
            assert_eq!(count(&w, "session-idle"), 1, "{state}: marked once");
            w.store
                .set_session_idle(&session, false, Actor::Hook)
                .unwrap();
            hook_event(
                &w,
                &task,
                &session,
                "prompt",
                &serde_json::json!({ "notification": false }),
            );
            run_tick(&mut w);
            assert!(!idle_marked(&w, &session), "{state}: taken back");
        }
    }

    #[test]
    fn a_running_shell_keeps_the_place_and_waits() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        let launcher = sleeper();
        let pid = launcher.id();
        w.children.push(launcher);
        w.store
            .session_launched(&session, pid, headwork::ops::waiting::FAKE_CLAUDE, "job")
            .unwrap();
        w.slots.set_shell(true);
        after(&mut w, 21);
        after(&mut w, 60);
        assert_eq!(word_of(&w, &session), "background-wait");
        assert!(!idle_marked(&w, &session), "a shell runs");
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        assert!(typed(&w, &surface).is_empty(), "{:?}", w.host.calls());
    }

    #[test]
    fn the_push_goes_out_under_the_failures_policy() {
        let mut w = world();
        w.config.notify.push = headwork_core::config::NotifyPush::Failures;
        let (task, _, _) = quiet_session(&mut w, "sand");
        after(&mut w, 21);
        after(&mut w, 20);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn a_push_waits_for_the_host() {
        let mut w = world();
        let (task, _, _) = quiet_session(&mut w, "sand");
        after(&mut w, 21);
        w.host.set_unrunnable(true);
        after(&mut w, 20);
        run_tick(&mut w);
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        assert_eq!(open_stalls(&w), 1, "the stall is kept");
        w.host.set_unrunnable(false);
        run_tick(&mut w);
        run_tick(&mut w);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn a_push_the_host_does_not_take_is_not_repeated_every_pass() {
        let mut w = world();
        let (task, _, _) = quiet_session(&mut w, "sand");
        after(&mut w, 21);
        w.host.fail_notify();
        after(&mut w, 20);
        for _ in 0..3 {
            run_tick(&mut w);
        }
        assert_eq!(count(&w, "quiet-push"), 1, "one push");
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn what_changes_between_the_look_and_the_typing_stops_the_line() {
        for (case, sql) in [
            (
                "ask",
                "INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at)
                 SELECT task_id, id, 'question', 'Which?', '[]', 'open', last_event_at FROM sessions",
            ),
            ("ended", "UPDATE sessions SET state = 'ended'"),
            ("state", "UPDATE tasks SET state = 'closing'"),
            (
                "waiting mark",
                "UPDATE sessions SET waiting_since = last_event_at",
            ),
            (
                "hook",
                "UPDATE sessions SET last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
            ),
            (
                "prompt",
                "INSERT INTO events (at, actor, task_id, session_id, type, data)
                 SELECT last_event_at, 'hook', task_id, id, 'prompt', '{}' FROM sessions",
            ),
        ] {
            let mut w = world();
            let (_, _, surface) = quiet_session(&mut w, "sand");
            later(&w, 21);
            let path = w.home.store_path();
            w.host.during_next_read(move || {
                rusqlite::Connection::open(path)
                    .unwrap()
                    .execute_batch(sql)
                    .unwrap();
            });
            run_tick(&mut w);
            assert!(typed(&w, &surface).is_empty(), "{case}");
            assert_eq!(count(&w, "nudge"), 0, "{case}");
        }
    }

    #[test]
    fn a_stall_an_older_build_recorded_gets_no_second_line() {
        for (event, detail) in [
            (
                "nudge",
                serde_json::json!({
                    "word": "nothing-pending", "cause": "c", "next_action": "n", "informational": false,
                    "needs_action": true, "told": "nothing-pending", "nudged": ["nothing-pending"], "state": "working"
                }),
            ),
            ("quiet-nudge", serde_json::json!({})),
        ] {
            let mut w = world();
            let (task, session, surface) = quiet_session(&mut w, "sand");
            w.store
                .append_event(
                    Actor::Tick,
                    Some(task.id),
                    Some(&session),
                    event,
                    &serde_json::json!({
                        "cause": "nothing-pending", "text": CARRY_ON, "line": "done", "entered": true
                    }),
                )
                .unwrap();
            for (key, rule) in [
                (format!("stuck:{session}"), FindingId::Stuck),
                (format!("idle-slot:{session}"), FindingId::RulesStale),
            ] {
                w.store
                    .raise_finding(&key, rule, Some(task.id), &detail, Actor::Tick)
                    .unwrap();
            }
            db(&w)
                .execute(
                    "UPDATE findings SET rule = 'idle-slot' WHERE key LIKE 'idle-slot:%'",
                    [],
                )
                .unwrap();
            after(&mut w, 25);
            assert!(typed(&w, &surface).is_empty(), "{event}");
            after(&mut w, 20);
            assert_eq!(pushes(&w, &task).len(), 1, "{event}: the push comes");
            let open: i64 = db(&w)
                .query_row(
                    "SELECT COUNT(*) FROM findings WHERE rule = 'idle-slot' AND resolved_at IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(open, 0, "{event}: the retired finding is cleared");
        }
    }

    #[test]
    fn a_stall_found_hours_late_gets_its_line_before_its_push() {
        let mut w = world();
        let (task, _, surface) = quiet_session(&mut w, "sand");
        after(&mut w, 9 * 60);
        assert_eq!(typed(&w, &surface), [CARRY_ON]);
        assert!(pushes(&w, &task).is_empty(), "{:?}", w.host.calls());
        after(&mut w, 21);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
    }

    #[test]
    fn a_merged_or_closing_task_and_a_part_get_the_push_without_a_line() {
        for state in ["merged", "closing", "part"] {
            let mut w = world();
            let (task, session, surface) = quiet_session(&mut w, "sand");
            if state == "part" {
                let (lead, _, _) = quiet_session(&mut w, "lead");
                db(&w)
                    .execute(
                        "UPDATE tasks SET parent_id = ?1 WHERE id = ?2",
                        [lead.id.0, task.id.0],
                    )
                    .unwrap();
            } else {
                set_state(&w, &task, state);
            }
            after(&mut w, 21);
            after(&mut w, 20);
            assert!(typed(&w, &surface).is_empty(), "{state}");
            let told = pushes(&w, &task);
            assert_eq!(told.len(), 1, "{state}: {:?}", w.host.calls());
            assert_eq!(told[0].contains(&format!(" in {state} ")), state != "part");
            assert_eq!(
                idle_marked(&w, &session),
                state != "closing",
                "{state}: a closing session is not freed"
            );
        }
    }

    #[test]
    fn a_pane_that_cannot_be_read_for_a_while_keeps_the_stall() {
        let mut w = world();
        let (task, _, surface) = quiet_session(&mut w, "sand");
        after(&mut w, 21);
        w.host.fail_screen(&surface);
        after(&mut w, 25);
        run_tick(&mut w);
        assert_eq!(pushes(&w, &task).len(), 1, "the push needs no screen");
        assert_eq!(open_stalls(&w), 1, "kept");
        assert_eq!(count(&w, "finding-cleared"), 0, "kept");
        assert_eq!(typed(&w, &surface).len(), 1);
    }

    #[test]
    fn a_session_without_a_pane_is_told_about_at_40_minutes() {
        let mut w = world();
        let (task, session, surface) = quiet_session(&mut w, "sand");
        db(&w)
            .execute(
                "UPDATE sessions SET host_surface = NULL WHERE id = ?1",
                [&session],
            )
            .unwrap();
        after(&mut w, 21);
        after(&mut w, 20);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
        assert!(typed(&w, &surface).is_empty(), "no line");
    }

    #[test]
    fn a_screen_that_moves_once_keeps_a_stall_that_was_told() {
        let mut w = world();
        let (task, _, surface) = quiet_session(&mut w, "sand");
        w.host.set_screen(&surface, DIALOG_SCREEN);
        after(&mut w, 21);
        run_tick(&mut w);
        after(&mut w, 20);
        assert_eq!(pushes(&w, &task).len(), 1, "{:?}", w.host.calls());
        w.host.set_screen(&surface, &format!("{DIALOG_SCREEN} 1s"));
        after(&mut w, 5);
        assert_eq!(open_stalls(&w), 1, "kept through the look");
        assert_eq!(count(&w, "finding-cleared"), 0, "never cleared");
        for _ in 0..3 {
            after(&mut w, 30);
        }
        assert_eq!(pushes(&w, &task).len(), 1, "not told as a new stall");
    }

    #[test]
    fn a_new_cause_of_a_keep_task_gets_its_own_line_and_a_returning_one_none() {
        let mut w = world();
        let (task, _, surface) = quiet_session(&mut w, "sand");
        make_keep(&w, &task);
        open_pr(&mut w, &task, ChecksState::Failing, Mergeable::Mergeable);
        after(&mut w, 21);
        assert_eq!(typed(&w, &surface).len(), 1, "{:?}", w.host.calls());
        open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable);
        run_tick(&mut w);
        assert_eq!(open_stalls(&w), 0, "left to stand");
        open_pr(&mut w, &task, ChecksState::Failing, Mergeable::Mergeable);
        after(&mut w, 60);
        assert_eq!(typed(&w, &surface).len(), 1, "the same line only once");
        open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Mergeable);
        run_tick(&mut w);
        open_pr(&mut w, &task, ChecksState::Passing, Mergeable::Conflicting);
        after(&mut w, 60);
        let lines = typed(&w, &surface);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].contains("conflicts with its base"), "{lines:?}");
    }

    #[test]
    fn a_review_result_beside_a_live_part_is_recorded_as_a_wait() {
        let mut w = world_extra(false, LEADS);
        let (_, session, _) = waiting(&mut w, "review-finished");
        after(&mut w, 21);
        let detail = w
            .store
            .finding_detail(&format!("stuck:{session}"))
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["acts"], true, "the part is as quiet: {detail}");
        db(&w)
            .execute(
                "UPDATE sessions SET state = 'starting' WHERE id <> ?1",
                [&session],
            )
            .unwrap();
        run_tick(&mut w);
        let detail = w
            .store
            .finding_detail(&format!("stuck:{session}"))
            .unwrap()
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["word"], "review-finished", "{detail}");
        assert_eq!(detail["acts"], false, "its part will wake it: {detail}");
    }

    #[test]
    fn a_cause_a_part_or_a_pane_that_changes_during_the_look_stops_the_line() {
        for (case, sql) in [
            ("none", ""),
            ("cause", "UPDATE prs SET state = 'closed'"),
            (
                "part",
                "UPDATE tasks SET state = 'working' WHERE parent_id IS NOT NULL;
                 UPDATE sessions SET state = 'starting'
                 WHERE task_id IN (SELECT id FROM tasks WHERE parent_id IS NOT NULL)",
            ),
            (
                "pane",
                "UPDATE sessions SET host_surface = 'surf-99' WHERE host_surface = 'surf-3'",
            ),
        ] {
            let mut w = world_extra(false, LEADS);
            let (task, _, surface) = quiet_session(&mut w, "sand");
            if case == "cause" {
                open_pr(&mut w, &task, ChecksState::Failing, Mergeable::Mergeable);
            } else {
                let (part, _) = working_part(&mut w, &task, "part");
                request_review(&mut w, &task, "done", Some(&part));
                set_state(&w, &part, "failed");
            }
            later(&w, 21);
            let path = w.home.store_path();
            w.host.during_next_read(move || {
                rusqlite::Connection::open(path)
                    .unwrap()
                    .execute_batch(sql)
                    .unwrap();
            });
            run_tick(&mut w);
            assert_eq!(
                count(&w, "nudge"),
                usize::from(case == "none"),
                "{case}: {:?}",
                w.host.calls()
            );
            assert_eq!(typed(&w, &surface).len(), usize::from(case == "none"));
        }
    }

    #[test]
    fn a_task_that_leaves_the_watched_states_loses_its_stall() {
        let mut w = world();
        let (task, _, _) = quiet_session(&mut w, "sand");
        after(&mut w, 21);
        assert_eq!(open_stalls(&w), 1);
        set_state(&w, &task, "needs_user");
        run_tick(&mut w);
        assert_eq!(open_stalls(&w), 0);
    }

    #[test]
    fn each_cause_types_its_own_line() {
        for (case, line) in [
            (
                "review-finished",
                "headwork: review 1 finished: read its result, then report and call done.",
            ),
            (
                "review-failed",
                "headwork: review 1 failed and was cancelled: request a new review with review_start, or report without one.",
            ),
            (
                "review-findings",
                "headwork: your reviewer waits on your answers to review 1: fix or dispute the findings, then call review_resolve.",
            ),
            (
                "review-never-started",
                "headwork: review 1 was requested and never started: start it with review_start, or ask the user to end it \
                 (headwork review end 1 --note why).",
            ),
            (
                "dependency-pr",
                "headwork: you wait on the pull request of demo-first: run headwork wait --task demo-first --merged in the \
                 background, or call item_block with reason event and then done with outcome partial.",
            ),
            (
                "dependency-merged",
                "headwork: demo-first merged: rebase onto the default branch (git fetch, git rebase) and push with \
                 --force-with-lease.",
            ),
        ] {
            let mut w = world_extra(false, LEADS);
            let (task, session, surface) = quiet_session(&mut w, "sand");
            match case {
                "review-finished" => request_review(&mut w, &task, "done", None),
                "review-failed" => request_review(&mut w, &task, "failed", None),
                "review-findings" => request_review(&mut w, &task, "delivered", None),
                "review-never-started" => request_review(&mut w, &task, "requested", None),
                _ => {
                    let (first, _, _) = quiet_session(&mut w, "first");
                    db(&w)
                        .execute(
                            "UPDATE tasks SET depends_on = ?1 WHERE id = ?2",
                            [first.id.0, task.id.0],
                        )
                        .unwrap();
                    if case == "dependency-merged" {
                        w.store
                            .append_event(
                                Actor::Tick,
                                Some(first.id),
                                None,
                                "transition",
                                &serde_json::json!({ "from": "in_review", "to": "merged" }),
                            )
                            .unwrap();
                    }
                }
            }
            after(&mut w, 21);
            run_tick(&mut w);
            assert_eq!(typed(&w, &surface), [line], "{case}");
            assert_eq!(word_of(&w, &session), case);
        }
    }
}

mod quiet_parts {
    use super::*;

    const IDLE_SCREEN: &str = "────\n> \n────\n  ? for shortcuts";

    struct Gap {
        w: World,
        lead: Task,
        surface: SurfaceId,
        part: Task,
        part_session: String,
        review: i64,
    }

    fn quiet_for(w: &World, session: &str, minutes: u32) {
        db(w)
            .execute(
                &format!(
                    "UPDATE sessions SET last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{minutes} minutes') WHERE id = ?1"
                ),
                [session],
            )
            .unwrap();
    }

    fn set_state(w: &World, task: &Task, state: &str) {
        db(w)
            .execute(
                "UPDATE tasks SET state = ?1 WHERE id = ?2",
                rusqlite::params![state, task.id.0],
            )
            .unwrap();
    }

    fn gap(review_state: &str) -> Gap {
        let mut w = world_extra(false, LEADS);
        let (lead, session) = working(&mut w, "sand");
        let surface = stuck_surface(&w, &session);
        w.host.set_screen(&surface, IDLE_SCREEN);
        let (part, part_session) = working_part(&mut w, &lead, "part");
        let review = w
            .store
            .request_review(
                lead.id,
                "code",
                headwork_core::review::Level::Standard,
                "",
                Actor::User,
            )
            .unwrap();
        w.store
            .set_review_target(review.id, Some(part.id), "base", "head", Actor::Tick)
            .unwrap();
        set_review_state(&w, review_state);
        quiet_for(&w, &session, 21);
        Gap {
            w,
            lead,
            surface,
            part,
            part_session,
            review: review.id,
        }
    }

    fn typed(w: &World, surface: &SurfaceId) -> Vec<String> {
        let start = format!("send {surface} headwork: ");
        w.host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with(&start))
            .collect()
    }

    fn quiet_line(gap: &Gap) -> String {
        format!(
            "send {} headwork: {} will not wake you: it has been quiet with nothing running; message it or drop it with \
             `part_drop`.",
            gap.surface, gap.part.name
        )
    }

    #[test]
    fn a_merged_lead_is_told_when_its_rechecking_reviewer_goes_quiet() {
        let mut gap = gap("rechecking");
        set_state(&gap.w, &gap.lead, "merged");
        quiet_for(&gap.w, &gap.part_session, 5);
        run_tick(&mut gap.w);
        assert!(
            typed(&gap.w, &gap.surface).is_empty(),
            "an active reviewer wakes the lead"
        );
        quiet_for(&gap.w, &gap.part_session, 21);
        run_tick(&mut gap.w);
        later(&gap.w, 41);
        run_tick(&mut gap.w);
        assert!(
            typed(&gap.w, &gap.surface).is_empty(),
            "no line in merged: {:?}",
            gap.w.host.calls()
        );
        assert_eq!(
            told(
                &gap.w,
                "demo-sand has been quiet in merged for 41 min: demo-sand-part will not wake it"
            ),
            1,
            "{:?}",
            gap.w.host.calls()
        );
    }

    #[test]
    fn a_quiet_part_waiting_on_the_user_or_running_work_is_not_quiet() {
        let mut gap = gap("running");
        quiet_for(&gap.w, &gap.part_session, 40);
        open_ask(&mut gap.w, &gap.part, &gap.part_session);
        run_tick(&mut gap.w);
        assert!(typed(&gap.w, &gap.surface).is_empty(), "an ask");
        db(&gap.w)
            .execute("UPDATE asks SET state = 'answered'", [])
            .unwrap();
        set_state(&gap.w, &gap.part, "working");
        let child = sleeper();
        let argv = vec!["train".to_owned()];
        gap.w
            .store
            .register_job(
                &NewJob {
                    task_id: Some(gap.part.id),
                    session_id: Some(&gap.part_session),
                    project: "demo",
                    label: "training",
                    park_policy: ParkPolicy::Finish,
                    argv: &argv,
                    cwd: ".",
                    pid: Some(child.id()),
                    identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                    checkpoint_path: None,
                    gate: None,
                    restart: false,
                    log_path: "train.log",
                },
                Actor::Worker,
            )
            .unwrap();
        gap.w.children.push(child);
        quiet_for(&gap.w, &gap.part_session, 40);
        run_tick(&mut gap.w);
        assert!(typed(&gap.w, &gap.surface).is_empty(), "a job");
    }

    #[test]
    fn a_merged_lead_is_told_about_a_failed_part_beside_a_finished_review() {
        let mut gap = gap("done");
        set_state(&gap.w, &gap.part, "failed");
        gap.w
            .store
            .record_pr(
                gap.lead.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 9,
                    url: "https://github.com/acme/demo/pull/9",
                    state: "merged",
                },
                Actor::Worker,
            )
            .unwrap();
        run_tick(&mut gap.w);
        assert_eq!(state(&gap.w, &gap.lead), TaskState::Merged, "taken there");
        later(&gap.w, 21);
        run_tick(&mut gap.w);
        assert!(typed(&gap.w, &gap.surface).is_empty(), "no line in merged");
        assert_eq!(
            told(
                &gap.w,
                "demo-sand has been quiet in merged for 42 min: demo-sand-part will not wake it"
            ),
            1,
            "{:?}",
            gap.w.host.calls()
        );
    }

    #[test]
    fn a_lead_whose_reviewer_is_closing_is_told_its_review_finished() {
        let mut gap = gap("done");
        set_state(&gap.w, &gap.part, "closing");
        run_tick(&mut gap.w);
        assert_eq!(
            typed(&gap.w, &gap.surface),
            [format!(
                "send {} headwork: review {} finished: read its result, then report and call done.",
                gap.surface, gap.review
            )]
        );
    }

    #[test]
    fn a_finished_review_is_not_typed_while_a_part_will_wake_the_lead() {
        let mut gap = gap("done");
        run_tick(&mut gap.w);
        assert!(
            typed(&gap.w, &gap.surface).is_empty(),
            "{:?}",
            gap.w.host.calls()
        );
    }

    fn run_shell_of(gap: &mut Gap, session: &str) {
        let launcher = sleeper();
        let pid = launcher.id();
        gap.w.children.push(launcher);
        gap.w
            .store
            .session_launched(session, pid, headwork::ops::waiting::FAKE_CLAUDE, "job")
            .unwrap();
        gap.w.slots.set_shell(true);
    }

    fn sql(gap: &Gap, statement: &str) {
        db(&gap.w).execute(statement, [&gap.part_session]).unwrap();
    }

    #[test]
    fn a_part_that_runs_waits_on_a_dialog_or_cannot_be_judged_is_not_quiet() {
        for case in [
            "background work",
            "shell",
            "waiting mark",
            "unknown claude",
            "session not live",
        ] {
            let mut gap = gap("running");
            let session = gap.part_session.clone();
            match case {
                "background work" => {
                    gap.w
                        .store
                        .append_event(
                            Actor::Hook,
                            Some(gap.part.id),
                            Some(&session),
                            "tool-used",
                            &serde_json::json!({ "tool": "Bash", "background": true, "key": "b9" }),
                        )
                        .unwrap();
                }
                "shell" => run_shell_of(&mut gap, &session),
                "waiting mark" => {
                    gap.w
                        .store
                        .set_session_waiting(&session, true, Actor::Hook)
                        .unwrap();
                }
                "unknown claude" => {
                    gap.w.slots.set_shell(false);
                    sql(&gap, "UPDATE sessions SET claude_pid = NULL WHERE id = ?1");
                }
                _ => sql(&gap, "UPDATE sessions SET state = 'starting' WHERE id = ?1"),
            }
            quiet_for(&gap.w, &session, 40);
            run_tick(&mut gap.w);
            assert!(
                typed(&gap.w, &gap.surface).is_empty(),
                "{case}: {:?}",
                gap.w.host.calls()
            );
            match case {
                "background work" => sql(
                    &gap,
                    "DELETE FROM events WHERE type = 'tool-used' AND session_id = ?1",
                ),
                "shell" => gap.w.slots.set_shell(false),
                "waiting mark" => {
                    gap.w
                        .store
                        .set_session_waiting(&session, false, Actor::Hook)
                        .unwrap();
                }
                "unknown claude" => sql(
                    &gap,
                    "UPDATE sessions SET claude_pid = 4000000000 WHERE id = ?1",
                ),
                _ => sql(&gap, "UPDATE sessions SET state = 'live' WHERE id = ?1"),
            }
            quiet_for(&gap.w, &session, 40);
            run_tick(&mut gap.w);
            later(&gap.w, 21);
            run_tick(&mut gap.w);
            assert_eq!(
                typed(&gap.w, &gap.surface),
                [quiet_line(&gap)],
                "{case} gone"
            );
        }
    }

    #[test]
    fn a_lead_running_its_own_shell_is_not_told_about_a_quiet_part() {
        let mut gap = gap("running");
        let lead_session = gap.w.store.session_of(gap.lead.id).unwrap().unwrap().id;
        run_shell_of(&mut gap, &lead_session);
        quiet_for(&gap.w, &lead_session, 21);
        quiet_for(&gap.w, &gap.part_session, 40);
        run_tick(&mut gap.w);
        let report = run_tick(&mut gap.w);
        assert!(
            typed(&gap.w, &gap.surface).is_empty(),
            "{:?}",
            gap.w.host.calls()
        );
        assert_eq!(
            stuck_word(&report, "demo-sand"),
            "background-wait",
            "{:?}",
            report.lines
        );
        gap.w.slots.set_shell(false);
        run_tick(&mut gap.w);
        later(&gap.w, 21);
        run_tick(&mut gap.w);
        assert_eq!(
            typed(&gap.w, &gap.surface),
            [quiet_line(&gap)],
            "shell gone"
        );
    }
}

mod stall_report {
    use super::*;
    use headwork::ops::usage::stalls;
    use headwork_core::stalls::{LetThrough, PromptKind};
    use headwork_core::usage::UsageConfig;

    /// Backdates from the session's start, not from `now`, so that the gaps between a session's events are exact.
    fn event_seconds_ago(
        w: &World,
        task: &Task,
        session: &str,
        kind: &str,
        data: &serde_json::Value,
        seconds_ago: i64,
    ) {
        w.store
            .append_event(Actor::Hook, Some(task.id), Some(session), kind, data)
            .unwrap();
        db(w)
            .execute(
                &format!(
                    "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ',
                         (SELECT started_at FROM sessions WHERE id = ?1), '-{seconds_ago} seconds')
                     WHERE id = (SELECT max(id) FROM events)"
                ),
                [session],
            )
            .unwrap();
    }

    fn user_prompt() -> serde_json::Value {
        serde_json::json!({ "notification": false, "pr_comment": false, "cross_session": false, "neutral": false })
    }

    fn gap(w: &mut World) -> (Task, String) {
        let (task, session) = working(w, "sand");
        event_seconds_ago(w, &task, &session, "prompt", &user_prompt(), 6 * 3600);
        event_seconds_ago(
            w,
            &task,
            &session,
            "tool-used",
            &serde_json::json!({ "tool": "Bash" }),
            6 * 3600 - 60,
        );
        event_seconds_ago(w, &task, &session, "prompt", &user_prompt(), 4 * 3600);
        (task, session)
    }

    #[test]
    fn a_long_quiet_gap_is_listed_with_what_let_it_through() {
        let mut w = world();
        let (task, _) = gap(&mut w);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert_eq!(report.gaps, 1, "{report:?}");
        let stall = &report.stalls[0];
        assert_eq!(stall.task, task.name.to_string());
        assert_eq!(stall.let_through, LetThrough::Other);
        assert_eq!(stall.ended_by, PromptKind::User);
        assert!((report.hours - 2.0).abs() < 0.05, "{}", report.hours);
        let other = report
            .causes
            .iter()
            .find(|cause| cause.let_through == LetThrough::Other)
            .unwrap();
        assert_eq!(other.gaps, 1);
    }

    #[test]
    fn a_killed_wait_hides_its_own_gap_but_not_the_later_ones() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let wait = serde_json::json!({ "pid": 77 });
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 12 * 3600);
        event_seconds_ago(&w, &task, &session, "wait-started", &wait, 12 * 3600 - 10);
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 10 * 3600);
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 6 * 3600);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert_eq!(report.gaps, 1, "{report:?}");
        assert_eq!(report.stalls[0].seconds(), 4 * 3600);
    }

    #[test]
    fn work_started_with_an_id_holds_the_gap_until_a_notification_ends_it() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 12 * 3600);
        event_seconds_ago(
            &w,
            &task,
            &session,
            "tool-used",
            &serde_json::json!({ "tool": "Bash", "background": true, "key": "b1" }),
            12 * 3600 - 10,
        );
        let ended = serde_json::json!({
            "notification": true, "agent": "b1", "final": true, "neutral": false,
            "pr_comment": false, "cross_session": false
        });
        event_seconds_ago(&w, &task, &session, "prompt", &ended, 8 * 3600);
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 4 * 3600);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert_eq!(report.gaps, 1, "{report:?}");
        assert_eq!(
            report.stalls[0].seconds(),
            4 * 3600,
            "only the gap after it ended"
        );
    }

    fn final_notification(agent: &str) -> serde_json::Value {
        serde_json::json!({
            "notification": true, "agent": agent, "final": true, "neutral": false,
            "pr_comment": false, "cross_session": false
        })
    }

    #[test]
    fn a_final_notification_of_a_stopped_keyed_start_finishes_nothing_unkeyed() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let h = 3600;
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 20 * h);
        let unkeyed = serde_json::json!({ "tool": "Bash", "background": true });
        event_seconds_ago(&w, &task, &session, "tool-used", &unkeyed, 20 * h - 600);
        let keyed = serde_json::json!({ "tool": "Bash", "background": true, "key": "k1" });
        event_seconds_ago(&w, &task, &session, "tool-used", &keyed, 20 * h - 700);
        let stop = serde_json::json!({ "tool": "TaskStop", "stopped": "k1" });
        event_seconds_ago(&w, &task, &session, "tool-used", &stop, 20 * h - 800);
        event_seconds_ago(
            &w,
            &task,
            &session,
            "prompt",
            &final_notification("k1"),
            16 * h,
        );
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 12 * h);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert_eq!(
            report.gaps, 0,
            "the unkeyed start is still pending: {report:?}"
        );
    }

    #[test]
    fn a_final_notification_counts_once_per_turn_and_an_earlier_turn_does_not_carry() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let h = 3600;
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 30 * h);
        event_seconds_ago(
            &w,
            &task,
            &session,
            "prompt",
            &final_notification("a1"),
            29 * h,
        );
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 28 * h);
        let unkeyed = serde_json::json!({ "tool": "Bash", "background": true });
        event_seconds_ago(&w, &task, &session, "tool-used", &unkeyed, 28 * h - 600);
        event_seconds_ago(
            &w,
            &task,
            &session,
            "prompt",
            &final_notification("a1"),
            27 * h,
        );
        event_seconds_ago(&w, &task, &session, "prompt", &user_prompt(), 20 * h);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert!(
            report.stalls.iter().any(|stall| stall.seconds() == 7 * h),
            "the gap after the second final is no longer held: {report:?}"
        );
    }

    #[test]
    fn a_gap_with_an_ask_open_or_before_the_window_is_left_out() {
        let mut w = world();
        let (task, session) = gap(&mut w);
        assert_eq!(
            stalls(&w.store, Some("1h")).unwrap().gaps,
            0,
            "ended before the window"
        );
        db(&w)
            .execute(
                "INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at)
                 VALUES (?1, ?2, 'question', 'q', '[]', 'open', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-5 hours'))",
                rusqlite::params![task.id.0, session],
            )
            .unwrap();
        assert_eq!(
            stalls(&w.store, Some("7d")).unwrap().gaps,
            0,
            "an ask stood open"
        );
    }

    fn superseded_ask(w: &World, task: &Task, session: &str, superseded_seconds_ago: i64) {
        db(w)
            .execute(
                "INSERT INTO asks (task_id, session_id, kind, question, options, state, created_at)
                 VALUES (?1, ?2, 'question', 'q', '[]', 'superseded', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-7 hours'))",
                rusqlite::params![task.id.0, session],
            )
            .unwrap();
        let ask = db(w)
            .query_row("SELECT max(id) FROM asks", [], |row| row.get::<_, i64>(0))
            .unwrap();
        let data = serde_json::json!({ "ask": ask, "reason": "user-typed-past" });
        event_seconds_ago(
            w,
            task,
            session,
            "ask-superseded",
            &data,
            superseded_seconds_ago,
        );
    }

    #[test]
    fn a_superseded_ask_was_open_until_it_closed() {
        for (superseded_seconds_ago, gaps) in [(4 * 3600, 0), (6 * 3600 + 600, 1)] {
            let mut w = world();
            let (task, session) = gap(&mut w);
            superseded_ask(&w, &task, &session, superseded_seconds_ago);
            let report = stalls(&w.store, Some("7d")).unwrap();
            assert_eq!(
                report.gaps, gaps,
                "superseded {superseded_seconds_ago} s ago: {report:?}"
            );
        }
    }

    #[test]
    fn stored_stop_events_and_refusals_name_the_cause_and_shrink_the_gap() {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let h = 3600;
        let store = |kind: &str, data: serde_json::Value, ago: i64| {
            event_seconds_ago(&w, &task, &session, kind, &data, ago);
        };
        let stop_hook = serde_json::json!({ "hook": "Stop" });
        let tool_hook = serde_json::json!({ "hook": "PreToolUse" });
        let ended = serde_json::json!({});
        store("prompt", user_prompt(), 40 * h);
        store("turn-stopped", ended.clone(), 40 * h - 10);
        store("prompt", user_prompt(), 36 * h);
        store("deny", stop_hook.clone(), 36 * h - 10);
        store("would-deny", stop_hook.clone(), 36 * h - 20);
        store("deny", stop_hook, 36 * h - 30);
        store("turn-stopped", ended.clone(), 36 * h - 40);
        store("prompt", user_prompt(), 30 * h);
        store(
            "tool-used",
            serde_json::json!({ "tool": "Bash" }),
            30 * h - 10,
        );
        store("prompt", user_prompt(), 24 * h);
        store("deny", tool_hook.clone(), 24 * h - 10);
        store("deny", tool_hook.clone(), 24 * h - 20);
        store("would-deny", tool_hook, 24 * h - 30);
        store("turn-stopped", ended.clone(), 23 * h);
        store("prompt", user_prompt(), 20 * h);
        store("turn-stopped", ended, 20 * h - 600);
        store("prompt", user_prompt(), 20 * h - 2000);
        let report = stalls(&w.store, Some("7d")).unwrap();
        let found: Vec<_> = report
            .stalls
            .iter()
            .map(|stall| (stall.seconds(), stall.let_through))
            .collect();
        assert_eq!(
            found,
            [
                (4 * h - 10, LetThrough::Other),
                (6 * h - 40, LetThrough::ThreeRefusals),
                (6 * h - 10, LetThrough::TurnDied),
                (3 * h, LetThrough::Other),
            ],
            "the last Stop leaves under 30 minutes: {report:?}"
        );
    }

    #[test]
    fn a_review_part_and_a_standing_session_are_not_listed() {
        for change in [
            "UPDATE tasks SET kind = 'review' WHERE id = ?1",
            "UPDATE tasks SET keep = 1 WHERE id = ?1",
        ] {
            let mut w = world();
            let (task, _) = gap(&mut w);
            db(&w)
                .execute(change, rusqlite::params![task.id.0])
                .unwrap();
            assert_eq!(stalls(&w.store, Some("7d")).unwrap().gaps, 0, "{change}");
        }
    }

    fn quiet(w: &World) -> (u64, f64) {
        let report =
            headwork::ops::numbers::report(&w.store, &UsageConfig::default(), None).unwrap();
        report
            .weeks
            .iter()
            .flat_map(|week| &week.projects)
            .fold((0, 0.0), |(gaps, hours), project| {
                (gaps + project.quiet_gaps, hours + project.quiet_hours)
            })
    }

    #[test]
    fn the_numbers_quiet_hours_leave_out_the_gap_of_a_review_part() {
        let mut w = world();
        let (task, _) = gap(&mut w);
        let (gaps, hours) = quiet(&w);
        assert_eq!(gaps, 1);
        assert!((hours - 2.0).abs() < 0.11, "{hours}");
        db(&w)
            .execute(
                "UPDATE tasks SET kind = 'review' WHERE id = ?1",
                rusqlite::params![task.id.0],
            )
            .unwrap();
        assert_eq!(quiet(&w).0, 0);
    }

    #[test]
    fn a_lead_with_an_open_part_is_listed_as_such_and_the_review_part_is_not() {
        let mut w = world();
        let (part, part_session) = working(&mut w, "sand-review");
        let (lead, _) = gap(&mut w);
        db(&w)
            .execute(
                "UPDATE tasks SET parent_id = ?1, kind = 'review' WHERE id = ?2",
                rusqlite::params![lead.id.0, part.id.0],
            )
            .unwrap();
        db(&w)
            .execute(
                "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-7 hours')
                 WHERE type = 'transition' AND task_id = ?1",
                rusqlite::params![part.id.0],
            )
            .unwrap();
        event_seconds_ago(&w, &part, &part_session, "prompt", &user_prompt(), 6 * 3600);
        event_seconds_ago(&w, &part, &part_session, "prompt", &user_prompt(), 4 * 3600);
        let report = stalls(&w.store, Some("7d")).unwrap();
        assert_eq!(report.gaps, 1, "{report:?}");
        assert_eq!(report.stalls[0].task, lead.name.to_string());
        assert_eq!(report.stalls[0].let_through, LetThrough::LeadPartOpen);
    }
}

#[test]
fn hook_failures_in_the_journal_raise_a_finding_that_clears_after_thirty_quiet_minutes() {
    let mut w = world();
    let journal = w.home.root().join("hook-failures.jsonl");
    std::fs::write(
        &journal,
        "{\"at\":\"t0\",\"kind\":\"timeout\",\"event\":\"Stop\",\"session\":\"s1\",\"error\":\"no answer\",\
         \"elapsed_ms\":13000,\"version\":\"2026.12.1\",\"commit\":\"abc\"}\n",
    )
    .unwrap();
    let report = run_tick(&mut w);
    assert!(!journal.exists(), "ingested and deleted");
    assert!(
        rules(&report).contains(&(FindingId::HookFailing, Status::Standing)),
        "{:?}",
        report.lines
    );
    let line = report
        .lines
        .iter()
        .find(|line| line.rule == FindingId::HookFailing)
        .unwrap();
    assert!(
        line.detail.contains("Stop") && line.detail.contains("2026.12.1"),
        "{}",
        line.detail
    );
    sql_for(
        &w,
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-29 minutes') WHERE type = 'hook-failed'",
    );
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::HookFailing).unwrap(),
        ["hook-failing"]
    );
    sql_for(
        &w,
        "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-31 minutes') WHERE type = 'hook-failed'",
    );
    run_tick(&mut w);
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::HookFailing)
            .unwrap()
            .len(),
        0
    );
}

mod desk_reload {
    use super::*;
    use headwork::ops::desk_reload::EVENT_DESK_RESTART;
    use headwork::ops::reload::{EVENT_BUILD, build_event};
    use headwork_core::Role;
    use headwork_store::{Launched, NewSession};

    fn live(w: &mut World, id: &str, role: Role, build: Option<&Path>) {
        w.store
            .record_session(
                &NewSession {
                    id: id.to_owned(),
                    task_id: None,
                    role,
                    rc_name: id.to_owned(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        let pid = std::process::id();
        w.store
            .session_launcher_recorded(
                id,
                Launched {
                    pid,
                    identity: headwork_adapters::proc::identify(pid).as_ref(),
                },
            )
            .unwrap();
        if let Some(exe) = build {
            w.store
                .append_event(Actor::User, None, Some(id), EVENT_BUILD, &build_event(exe))
                .unwrap();
        }
    }

    fn program(w: &World, content: &str) -> PathBuf {
        let exe = w.dir.path().join("headwork-installed.exe");
        std::fs::write(&exe, content).unwrap();
        exe
    }

    fn age_hooks(w: &World, id: &str, seconds: u32) {
        let db = rusqlite::Connection::open(w.home.store_path()).unwrap();
        db.execute(
            &format!(
                "UPDATE sessions SET started_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds'), \
                 last_event_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-{seconds} seconds') WHERE id = ?1"
            ),
            [id],
        )
        .unwrap();
    }

    fn run(w: &mut World, exe: &Path) -> TickReport {
        let env = Env {
            home: &w.home,
            config: &w.config,
            host: &w.host,
            exe,
            actor: Actor::Tick,
        };
        tick(
            &mut w.store,
            &TickEnv {
                env: &env,
                git: &w.git,
                disks: &w.disks,
                temp: w.dir.path(),
                limits: w.limits,
                updates: &w.updates,
                watch: &w.watch,
                slots: &w.slots,
                also_acting: w.acting,
            },
        )
        .unwrap()
    }

    fn restarts(w: &World) -> Vec<Vec<String>> {
        w.updates
            .started
            .borrow()
            .iter()
            .filter(|args| args.iter().any(|arg| arg == "--restart"))
            .cloned()
            .collect()
    }

    #[test]
    fn a_desk_whose_restart_cannot_be_recorded_still_leaves_the_next_restarted() {
        let mut w = world();
        let exe = old_desk(&mut w);
        live(&mut w, "d2", Role::Desk, Some(&exe));
        sql_for(
            &w,
            &format!(
                "UPDATE events SET data = json_set(data, '$.stamp', 'old') WHERE type = '{EVENT_BUILD}'"
            ),
        );
        age_hooks(&w, "d2", 3600);
        refuse_write(
            &w,
            "keep_restart",
            "INSERT ON events",
            &format!("NEW.type = '{EVENT_DESK_RESTART}' AND NEW.session_id = 'd1'"),
        );
        run(&mut w, &exe);
        assert!(
            restarts(&w)
                .iter()
                .any(|args| args.contains(&"d2".to_owned())),
            "{:?}",
            restarts(&w)
        );
        let keys = tick_error_keys(&w);
        assert!(
            keys.contains(&"tick-error:desk-restart:d1".to_owned()),
            "{keys:?}"
        );
    }

    fn old_desk(w: &mut World) -> PathBuf {
        let exe = program(w, "v1");
        live(w, "d1", Role::Desk, Some(&exe));
        std::fs::write(&exe, "v2 is longer").unwrap();
        age_hooks(w, "d1", 3600);
        exe
    }

    #[test]
    fn a_quiet_desk_on_an_old_build_is_restarted_once() {
        let mut w = world();
        let exe = old_desk(&mut w);
        run(&mut w, &exe);
        assert_eq!(
            restarts(&w),
            vec![
                ["desk", "--restart", "d1", "--now"]
                    .map(str::to_owned)
                    .to_vec()
            ]
        );
        assert_eq!(count(&w, EVENT_DESK_RESTART), 1);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1, "not again for the same build");
    }

    #[test]
    fn a_desk_with_no_build_event_counts_as_old() {
        let mut w = world();
        let exe = program(&w, "v1");
        live(&mut w, "d1", Role::Desk, None);
        age_hooks(&w, "d1", 3600);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1);
    }

    #[test]
    fn a_console_is_restarted_with_the_console_verb() {
        let mut w = world();
        let exe = program(&w, "v1");
        live(&mut w, "c1", Role::Console, None);
        age_hooks(&w, "c1", 3600);
        run(&mut w, &exe);
        assert_eq!(restarts(&w)[0][0], "console");
    }

    #[test]
    fn a_desk_that_hooked_within_five_minutes_waits() {
        let mut w = world();
        let exe = old_desk(&mut w);
        age_hooks(&w, "d1", 60);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
    }

    #[test]
    fn a_desk_in_the_middle_of_a_turn_waits() {
        let mut w = world();
        let exe = old_desk(&mut w);
        w.store
            .append_event(
                Actor::Hook,
                None,
                Some("d1"),
                "prompt",
                &serde_json::json!({}),
            )
            .unwrap();
        age_hooks(&w, "d1", 1800);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
        w.store
            .append_event(
                Actor::Hook,
                None,
                Some("d1"),
                "turn-stopped",
                &serde_json::json!({}),
            )
            .unwrap();
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1, "a stop ends the turn");
    }

    #[test]
    fn a_turn_with_no_stop_counts_as_over_after_an_hour_without_hooks() {
        let mut w = world();
        let exe = old_desk(&mut w);
        w.store
            .append_event(
                Actor::Hook,
                None,
                Some("d1"),
                "prompt",
                &serde_json::json!({}),
            )
            .unwrap();
        age_hooks(&w, "d1", 1800);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "half an hour");
        age_hooks(&w, "d1", 7200);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1, "two hours");
    }

    #[test]
    fn a_desk_with_an_open_ask_waits() {
        let mut w = world();
        let exe = old_desk(&mut w);
        w.store
            .open_ask(
                &headwork_store::NewAsk {
                    task_id: None,
                    session_id: Some("d1".to_owned()),
                    kind: headwork_core::AskKind::Question,
                    question: "which?".to_owned(),
                    options: vec!["a".to_owned(), "b".to_owned()],
                    header: None,
                },
                Actor::Hook,
            )
            .unwrap();
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
    }

    #[test]
    fn a_stale_desk_is_not_restarted_while_the_host_cannot_run() {
        let mut w = world();
        let exe = old_desk(&mut w);
        w.host.set_unrunnable(true);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
        assert_eq!(count(&w, EVENT_DESK_RESTART), 0, "no attempt recorded");
        assert_eq!(tick_error_keys(&w), ["tick-error:host"]);
        w.host.set_unrunnable(false);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1, "restarted once the host runs");
    }

    #[test]
    fn a_desk_on_the_installed_build_is_left_alone() {
        let mut w = world();
        let exe = program(&w, "v1");
        live(&mut w, "d1", Role::Desk, Some(&exe));
        age_hooks(&w, "d1", 3600);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
    }

    #[test]
    fn a_restart_that_did_not_take_effect_is_a_finding_and_is_not_repeated() {
        let mut w = world();
        let exe = old_desk(&mut w);
        run(&mut w, &exe);
        w.store
            .append_event(
                Actor::Tick,
                None,
                Some("d1"),
                EVENT_DESK_RESTART,
                &serde_json::json!({ "to": newest_stamp(&exe), "at_ms": 1 }),
            )
            .unwrap();
        let report = run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 1, "no second restart");
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.rule == FindingId::TickError && line.detail.contains("d1")),
            "{:?}",
            report.lines
        );
    }

    fn newest_stamp(exe: &Path) -> String {
        build_event(exe)["stamp"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_task_session_is_never_touched() {
        let mut w = world();
        let exe = program(&w, "v1");
        let (_, session) = working(&mut w, "t1");
        age_hooks(&w, &session, 3600);
        run(&mut w, &exe);
        assert_eq!(restarts(&w).len(), 0, "nothing restarted");
    }
}

fn register_job(
    w: &mut World,
    task: &Task,
    session: &str,
    gate: Option<headwork_core::gate::GateClass>,
) -> Child {
    let child = sleeper();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(session),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Finish,
                argv: &argv,
                cwd: ".",
                pid: Some(child.id()),
                identity: headwork_adapters::proc::identify(child.id()).as_ref(),
                checkpoint_path: None,
                gate,
                restart: false,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    child
}

fn waits(w: &World, task: &Task) -> bool {
    w.store.waiting_task_ids().unwrap().contains(&task.id.0)
}

fn tick_thrice(w: &mut World) {
    for _ in 0..3 {
        run_tick(w);
    }
}

#[test]
fn a_working_task_with_only_a_running_gated_job_frees_its_place_and_takes_it_back() {
    use headwork_core::gate::GateClass;
    for gate in [GateClass::Cpu, GateClass::Gpu] {
        let mut w = world();
        let (task, session) = working(&mut w, "sand");
        let child = register_job(&mut w, &task, &session, Some(gate));
        later(&w, 31);
        tick_thrice(&mut w);
        assert!(idle_marked(&w, &session), "{gate:?}: only a gated job runs");
        assert!(waits(&w, &task), "{gate:?}: the place is free");
        assert!(
            w.store.waiting_task_ids().unwrap().contains(&task.id.0),
            "{gate:?}: the board counts it waiting"
        );
        assert_eq!(
            state(&w, &task),
            TaskState::Working,
            "{gate:?}: still working"
        );

        w.store.touch_session(&session).unwrap();
        run_tick(&mut w);
        assert!(
            !idle_marked(&w, &session),
            "{gate:?}: a turn takes the place back"
        );
        assert!(!waits(&w, &task), "{gate:?}: counted again");

        later(&w, 31);
        tick_thrice(&mut w);
        assert!(idle_marked(&w, &session), "{gate:?}: quiet again");
        common::end(child);
        tick_thrice(&mut w);
        assert!(
            !idle_marked(&w, &session),
            "{gate:?}: the last gated job ended"
        );
        assert!(!waits(&w, &task), "{gate:?}: counted again");
    }
}

#[test]
fn an_ungated_job_or_a_gated_job_with_other_work_keeps_the_place() {
    use headwork_core::gate::GateClass;
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let mut gated = register_job(&mut w, &task, &session, Some(GateClass::Gpu));
    let ungated = register_job(&mut w, &task, &session, None);
    later(&w, 31);
    tick_thrice(&mut w);
    assert!(!idle_marked(&w, &session), "an ungated job runs too");
    assert!(!waits(&w, &task), "keeps its place");
    common::end(ungated);

    let launcher = sleeper();
    let pid = launcher.id();
    w.children.push(launcher);
    w.store
        .session_launched(&session, pid, headwork::ops::waiting::FAKE_CLAUDE, "job")
        .unwrap();
    w.slots.set_shell(true);
    tick_thrice(&mut w);
    assert!(
        !idle_marked(&w, &session),
        "a shell runs beside the gated job"
    );
    assert!(!waits(&w, &task), "keeps its place");
    gated.kill().unwrap();
    gated.wait().unwrap();
}

fn lost_candidate(w: &mut World, task: &Task, session: &str, label: &str, restart: bool) -> i64 {
    let child = sleeper();
    let pid = child.id();
    common::end(child);
    let argv = vec!["bash".to_owned(), "-c".to_owned(), "exit 0".to_owned()];
    let log = w.dir.path().join(format!("{label}.log"));
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(session),
                project: "demo",
                label,
                park_policy: ParkPolicy::Rerun,
                argv: &argv,
                cwd: w.dir.path().to_str().unwrap(),
                pid: Some(pid),
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart,
                log_path: log.to_str().unwrap(),
            },
            Actor::Worker,
        )
        .unwrap()
}

#[test]
fn a_machine_loss_that_kills_a_job_has_the_tick_start_it_again_but_a_job_that_finished_before_stays_done()
 {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let finished = lost_candidate(&mut w, &task, &session, "finished", true);
    run_tick(&mut w);
    assert_eq!(
        w.store.job(finished).unwrap().unwrap().state,
        headwork_core::JobState::Done,
        "ended with no loss: done"
    );
    let killed = lost_candidate(&mut w, &task, &session, "killed", true);
    let once = lost_candidate(&mut w, &task, &session, "once", false);
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "machine-loss",
            &serde_json::json!({}),
        )
        .unwrap();
    run_tick(&mut w);
    let row = w.store.job(killed).unwrap().unwrap();
    assert_eq!(
        row.state,
        headwork_core::JobState::Running,
        "started again: {row:?}"
    );
    assert!(row.pid.is_some(), "{row:?}");
    let row = w.store.job(once).unwrap().unwrap();
    assert_eq!(
        row.state,
        headwork_core::JobState::Failed,
        "not restartable: {row:?}"
    );
    assert!(
        row.note
            .as_deref()
            .is_some_and(|note| note.starts_with("lost: ")),
        "{row:?}"
    );
    assert_eq!(count(&w, "job-lost-restart"), 1, "one restart logged");
}

#[test]
fn the_lost_jobs_stage_holds_off_while_dispatch_is_paused_or_the_machine_is_not_normal() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let job = lost_candidate(&mut w, &task, &session, "killed", true);
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "machine-loss",
            &serde_json::json!({}),
        )
        .unwrap();
    w.store
        .set_machine_mode(MachineMode::Parked, Actor::User)
        .unwrap();
    run_tick(&mut w);
    assert_eq!(
        w.store.job(job).unwrap().unwrap().state,
        headwork_core::JobState::Running,
        "not judged while the machine is parked"
    );
    w.store
        .set_machine_mode(MachineMode::Normal, Actor::User)
        .unwrap();
    w.store.pause_dispatch(Some("test"), Actor::User).unwrap();
    run_tick(&mut w);
    let row = w.store.job(job).unwrap().unwrap();
    assert!(
        row.is_lost(),
        "settled as lost, not started while paused: {row:?}"
    );
    assert_eq!(count(&w, "job-lost-restart"), 0, "no restart while paused");
}

#[test]
fn a_lost_job_of_an_interrupted_task_waits_for_the_task() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let job = lost_candidate(&mut w, &task, &session, "killed", true);
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "machine-loss",
            &serde_json::json!({}),
        )
        .unwrap();
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    w.store
        .transition(
            task.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Tick,
        )
        .unwrap();
    let shell = headwork_adapters::shell::default_shell();
    let started = headwork::ops::jobs::restart_lost(
        &mut w.store,
        &shell,
        Path::new("no-headwork"),
        Actor::Tick,
    )
    .unwrap();
    assert!(started.is_empty(), "{started:?}");
    assert!(w.store.job(job).unwrap().unwrap().is_lost());
}

/// Leaves what a closed task leaves behind: its place in the item's history, and no live link.
fn worked_by(w: &World, item: i64, task: &Task) {
    linked_as(w, item, task, "worker");
}

fn linked_as(w: &World, item: i64, task: &Task, role: &str) {
    rusqlite::Connection::open(w.home.store_path())
        .unwrap()
        .execute(
            "INSERT INTO item_tasks (item_id, task_id, role, linked_at) VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
            rusqlite::params![item, task.id.0, role],
        )
        .unwrap();
}

fn installed_event(w: &World, commit: &str) {
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "update-installed",
            &serde_json::json!({
                "tag": null, "from": "old", "to": format!("dev ({commit}, schema 1)"), "commit": commit, "checkout": null,
            }),
        )
        .unwrap();
}

#[test]
fn an_installed_edge_holds_its_item_until_the_installed_commit_holds_the_merge() {
    use headwork_core::backlog::{BacklogActor, DepNeeds, ItemStatus, Target};
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let main = w.dir.path().join("demo");
    let base = git(&main, &["rev-parse", "HEAD"]);
    std::fs::write(main.join("merged.txt"), "one").unwrap();
    git(&main, &["add", "merged.txt"]);
    git(&main, &["commit", "-m", "feat: merged"]);
    let merge = git(&main, &["rev-parse", "HEAD"]);
    let task = spawn_task(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Dependency", "Dependent"]);
    let (dep, next) = (ids[0], ids[1]);
    w.store
        .add_backlog_dependencies_needing(next, &[dep], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    worked_by(&w, dep, &task);
    let done =
        headwork_store::BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(dep, &done).unwrap();
    assert_eq!(item_status(&w, next).kind(), ItemStatus::Blocked);
    assert_eq!(w.store.backlog_item(next).unwrap().uninstalled_deps, [dep]);
    let url = "https://github.com/acme/demo/pull/7";
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "acme/demo",
                number: 7,
                url,
                state: "merged",
            },
            Actor::Worker,
        )
        .unwrap();
    w.git.set_merge_commit(url, &merge);
    installed_event(&w, &base);
    let report = run_tick(&mut w);
    assert_eq!(
        item_status(&w, next).kind(),
        ItemStatus::Blocked,
        "the installed commit predates the merge"
    );
    assert!(
        !rules(&report)
            .iter()
            .any(|(rule, _)| *rule == FindingId::TickError),
        "{:?}",
        rules(&report)
    );
    assert_eq!(count(&w, "dependency-installed"), 0);
    installed_event(&w, &merge);
    run_tick(&mut w);
    assert_eq!(
        item_status(&w, next),
        headwork_core::backlog::BacklogStatus::Backlog
    );
    assert_eq!(count(&w, "dependency-installed"), 1);
    assert_eq!(
        w.store.backlog_item(next).unwrap().uninstalled_deps,
        Vec::<i64>::new()
    );
}

#[test]
fn an_unreadable_merge_commit_keeps_the_item_blocked_and_names_the_dependency() {
    use headwork_core::backlog::{BacklogActor, DepNeeds, ItemStatus, Target};
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let main = w.dir.path().join("demo");
    let base = git(&main, &["rev-parse", "HEAD"]);
    let ids = add_demo_items(&mut w, &["Dependency", "Dependent"]);
    w.store
        .add_backlog_dependencies_needing(ids[1], &[ids[0]], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    let done =
        headwork_store::BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(ids[0], &done).unwrap();
    installed_event(&w, &base);
    let report = run_tick(&mut w);
    assert_eq!(item_status(&w, ids[1]).kind(), ItemStatus::Blocked);
    assert!(
        rules(&report).contains(&(FindingId::TickError, Status::Standing)),
        "{:?}",
        rules(&report)
    );
}

struct InstalledWorld {
    w: World,
    dep: i64,
    next: i64,
    merge: String,
    base: String,
}

fn pr_url(number: u64) -> String {
    format!("https://github.com/acme/demo/pull/{number}")
}

fn commit_on_main(w: &World, file: &str) -> String {
    let main = w.dir.path().join("demo");
    std::fs::write(main.join(file), "one").unwrap();
    git(&main, &["add", file]);
    git(&main, &["commit", "-m", "feat: merged"]);
    git(&main, &["rev-parse", "HEAD"])
}

fn record_merged(w: &mut World, task: &Task, repo: &str, number: u64) {
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo,
                number: i64::try_from(number).unwrap(),
                url: &format!("https://github.com/{repo}/pull/{number}"),
                state: "merged",
            },
            Actor::Worker,
        )
        .unwrap();
}

/// A dependency done by a merged pull request of its own task, which then closed and so unlinked it, and an item that
/// waits for the install of it. The installed commit predates the merge.
struct Shipped {
    w: World,
    next: i64,
    task: Task,
    base: String,
    merge: String,
}

fn shipped_world() -> Shipped {
    use headwork_core::backlog::{BacklogStatus, DepNeeds};
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let base = git(&w.dir.path().join("demo"), &["rev-parse", "HEAD"]);
    let merge = commit_on_main(&w, "merged.txt");
    installed_event(&w, &base);
    let ids = add_demo_items(&mut w, &["Dependency", "Dependent"]);
    let (dep, next) = (ids[0], ids[1]);
    let (task, session) = working(&mut w, "sand");
    link_item(&mut w, dep, &task);
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    let url = w.store.recorded_prs(task.id).unwrap()[0].url.clone();
    w.git.set_merge_commit(&url, &merge);
    reported(&w, &task, &session);
    close_past_grace(&mut w, &task);
    let done = w.store.backlog_item(dep).unwrap();
    assert_eq!(
        done.draft.status,
        BacklogStatus::Done,
        "finished by the merge"
    );
    assert!(done.task.is_none(), "unlinked by the close");
    w.store
        .add_backlog_dependencies_needing(next, &[dep], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    Shipped {
        w,
        next,
        task,
        base,
        merge,
    }
}

fn blocked(w: &World, id: i64) -> bool {
    item_status(w, id).kind() == headwork_core::backlog::ItemStatus::Blocked
}

#[test]
fn an_unlinked_dependency_in_the_installed_commit_frees_its_dependent_on_the_next_pass() {
    let mut x = shipped_world();
    installed_event(&x.w, &x.merge);
    run_tick(&mut x.w);
    assert!(!blocked(&x.w, x.next));
    assert_eq!(count(&x.w, "dependency-installed"), 1);
}

#[test]
fn an_unlinked_dependency_not_in_the_installed_commit_waits_for_a_later_install() {
    let mut x = shipped_world();
    installed_event(&x.w, &x.base);
    run_tick(&mut x.w);
    assert!(blocked(&x.w, x.next));
    assert_eq!(install_error_keys(&x.w), Vec::<String>::new());
    installed_event(&x.w, &x.merge);
    run_tick(&mut x.w);
    assert!(!blocked(&x.w, x.next));
}

#[test]
fn every_merged_pull_request_must_be_installed_also_one_merged_after_the_first_read() {
    let mut y = shipped_world();
    let second = commit_on_main(&y.w, "second.txt");
    installed_event(&y.w, &y.base);
    run_tick(&mut y.w);
    record_merged(&mut y.w, &y.task, "acme/demo", 8);
    y.w.git.set_merge_commit(&pr_url(8), &second);
    installed_event(&y.w, &y.merge);
    run_tick(&mut y.w);
    assert!(blocked(&y.w, y.next), "the later one is not installed");
    assert_eq!(count(&y.w, "dependency-installed"), 0);
    installed_event(&y.w, &second);
    run_tick(&mut y.w);
    assert!(!blocked(&y.w, y.next));
}

#[test]
fn a_later_commit_under_a_lower_pull_request_number_is_waited_for() {
    let mut x = shipped_world();
    let second = commit_on_main(&x.w, "second.txt");
    record_merged(&mut x.w, &x.task, "acme/demo", 6);
    x.w.git.set_merge_commit(&pr_url(6), &second);
    installed_event(&x.w, &x.merge);
    run_tick(&mut x.w);
    assert!(blocked(&x.w, x.next), "#6 is not installed");
    installed_event(&x.w, &second);
    run_tick(&mut x.w);
    assert!(!blocked(&x.w, x.next));
}

#[test]
fn only_merged_pull_requests_of_the_tasks_that_delivered_an_item_count_once_each() {
    let mut w = world();
    let item = add_demo_items(&mut w, &["Dependency"])[0];
    let tasks = [
        ("worker", 1),
        ("respawn", 2),
        ("replan", 3),
        ("analyzer", 4),
        ("reviewer", 5),
    ]
    .map(|(role, number)| {
        let task = spawn_task(&mut w, role);
        linked_as(&w, item, &task, role);
        record_merged(&mut w, &task, "acme/demo", number);
        task
    });
    record_merged(&mut w, &tasks[1], "acme/demo", 1);
    for (number, state) in [(6, "closed"), (7, "open")] {
        w.store
            .record_pr(
                tasks[0].id,
                &PrSeen {
                    repo: "acme/demo",
                    number,
                    url: &format!("https://github.com/acme/demo/pull/{number}"),
                    state,
                },
                Actor::Worker,
            )
            .unwrap();
    }
    assert_eq!(
        w.store.merged_pr_urls(item, "ACME/Demo").unwrap(),
        [pr_url(1), pr_url(2), pr_url(3)]
    );
}

#[test]
fn a_merged_pull_request_of_another_repository_is_ignored() {
    let mut x = shipped_world();
    record_merged(&mut x.w, &x.task, "acme/other", 3);
    installed_event(&x.w, &x.merge);
    run_tick(&mut x.w);
    assert!(!blocked(&x.w, x.next));
}

#[test]
fn install_marks_set_between_the_merge_and_the_close_survive_the_close() {
    use headwork_core::backlog::DepNeeds;
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let ids = add_demo_items(&mut w, &["Dependency", "Dependent"]);
    w.store
        .add_backlog_dependencies_needing(ids[1], &[ids[0]], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    let (task, session) = working(&mut w, "sand");
    link_item(&mut w, ids[0], &task);
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    w.store
        .mark_dependency_installed(ids[0], Actor::Tick)
        .unwrap();
    reported(&w, &task, &session);
    close_past_grace(&mut w, &task);
    assert!(w.store.backlog_item(ids[0]).unwrap().task.is_none());
    assert!(!blocked(&w, ids[1]));
    assert_eq!(w.store.installs_pending().unwrap(), Vec::new());
}

#[test]
fn a_dependency_with_no_merged_pull_request_is_told_once_with_the_way_out() {
    let mut x = installed_world(false);
    installed_event(&x.w, &x.base);
    run_tick(&mut x.w);
    age_findings(&x.w, 24);
    run_tick(&mut x.w);
    assert!(blocked(&x.w, x.next));
    assert_eq!(
        install_error_keys(&x.w),
        [format!("tick-error:installs:{}", x.dep)]
    );
    let command = format!("headwork backlog undepend {} --on {}", x.next, x.dep);
    assert_eq!(told(&x.w, &command), 1, "{:?}", x.w.host.calls());
    assert!(
        x.w.store.needs_you_asks().unwrap().is_empty(),
        "its notice names the way out, so nothing is asked"
    );
    assert_eq!(x.w.git.merge_commit_reads(), 0);
}

fn installed_world(with_task: bool) -> InstalledWorld {
    use headwork_core::backlog::{BacklogActor, DepNeeds, Target};
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let main = w.dir.path().join("demo");
    let base = git(&main, &["rev-parse", "HEAD"]);
    std::fs::write(main.join("merged.txt"), "one").unwrap();
    git(&main, &["add", "merged.txt"]);
    git(&main, &["commit", "-m", "feat: merged"]);
    let merge = git(&main, &["rev-parse", "HEAD"]);
    let ids = add_demo_items(&mut w, &["Dependency", "Dependent"]);
    let (dep, next) = (ids[0], ids[1]);
    w.store
        .add_backlog_dependencies_needing(next, &[dep], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    let linked = with_task.then(|| spawn_task(&mut w, "sand"));
    if let Some(task) = &linked {
        worked_by(&w, dep, task);
    }
    let done =
        headwork_store::BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    w.store.move_backlog_item(dep, &done).unwrap();
    if let Some(task) = linked {
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number: 7,
                    url: "https://github.com/acme/demo/pull/7",
                    state: "merged",
                },
                Actor::Worker,
            )
            .unwrap();
    }
    InstalledWorld {
        w,
        dep,
        next,
        merge,
        base,
    }
}

fn install_error_keys(w: &World) -> Vec<String> {
    w.store.open_finding_keys(FindingId::TickError).unwrap()
}

#[test]
fn a_dependency_with_no_pull_request_is_named_in_a_tick_error_and_stays_blocked() {
    let mut x = installed_world(false);
    installed_event(&x.w, &x.base);
    run_tick(&mut x.w);
    assert_eq!(
        install_error_keys(&x.w),
        [format!("tick-error:installs:{}", x.dep)]
    );
    assert_eq!(
        item_status(&x.w, x.next).kind(),
        headwork_core::backlog::ItemStatus::Blocked
    );
}

#[test]
fn a_host_that_fails_or_names_no_merge_commit_blocks_the_item_and_names_the_dependency() {
    let mut x = installed_world(true);
    installed_event(&x.w, &x.base);
    run_tick(&mut x.w);
    let keys = install_error_keys(&x.w);
    assert_eq!(
        keys,
        [format!("tick-error:installs:{}", x.dep)],
        "no merge commit named"
    );
    assert_eq!(x.w.git.merge_commit_reads(), 1);
    assert_eq!(told(&x.w, "not known to be installed"), 0, "no notice");
    run_tick(&mut x.w);
    assert_eq!(
        x.w.git.merge_commit_reads(),
        1,
        "a failed read waits before it is tried again"
    );
    assert_eq!(
        install_error_keys(&x.w),
        keys,
        "the finding stands while it waits"
    );
    assert_eq!(
        item_status(&x.w, x.next).kind(),
        headwork_core::backlog::ItemStatus::Blocked
    );
    let mut y = installed_world(true);
    y.w.git.set_lookups_down(true);
    installed_event(&y.w, &y.base);
    run_tick(&mut y.w);
    assert_eq!(
        install_error_keys(&y.w),
        [format!("tick-error:installs:{}", y.dep)]
    );
}

#[test]
fn a_dependency_found_not_installed_is_read_once_per_installed_commit() {
    let mut x = installed_world(true);
    x.w.git
        .set_merge_commit("https://github.com/acme/demo/pull/7", &x.merge);
    installed_event(&x.w, &x.base);
    run_tick(&mut x.w);
    run_tick(&mut x.w);
    assert_eq!(x.w.git.merge_commit_reads(), 1, "the merge commit is kept");
    run_tick(&mut x.w);
    installed_event(&x.w, &x.merge);
    run_tick(&mut x.w);
    assert_eq!(
        x.w.git.merge_commit_reads(),
        1,
        "still the kept merge commit"
    );
    assert_eq!(count(&x.w, "dependency-installed"), 1);
}

#[test]
fn an_unknown_installed_commit_is_a_tick_error_and_the_item_stays_blocked() {
    let mut x = installed_world(true);
    x.w.git
        .set_merge_commit("https://github.com/acme/demo/pull/7", &x.merge);
    installed_event(&x.w, "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef");
    run_tick(&mut x.w);
    assert_eq!(
        install_error_keys(&x.w),
        [format!("tick-error:installs:{}", x.dep)]
    );
    assert_eq!(
        item_status(&x.w, x.next).kind(),
        headwork_core::backlog::ItemStatus::Blocked
    );
}

#[test]
fn an_installed_edge_on_an_epic_is_refused() {
    let mut w = world();
    w.config.update.project = ProjectName::new("demo").unwrap();
    let shape = headwork_store::ItemShape {
        kind: Some(headwork_core::backlog::ItemKind::Epic),
        ..headwork_store::ItemShape::default()
    };
    let draft = headwork_core::backlog::BacklogDraft::from_line("demo", "Epic");
    let epic = w
        .store
        .add_backlog_item_shaped(
            &draft,
            Actor::User,
            headwork_core::backlog::BacklogActor::User,
            None,
            &shape,
        )
        .unwrap()
        .id;
    let env = env_as!(w, Actor::User);
    let refused = headwork::ops::backlog::check_installable(&w.store, &env, &[epic])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("name the child item"), "{refused}");
}

#[test]
fn a_task_whose_item_waits_for_the_install_is_refused_until_it_is_marked() {
    use headwork_core::lifecycle::Refusal;
    let mut x = installed_world(false);
    let new = headwork_store::NewTask {
        loop_spec: None,
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new("later").unwrap(),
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
        brief_path: "briefs/later.md".to_owned(),
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    let task =
        x.w.store
            .create_task(&x.w.config, &new, Actor::User)
            .unwrap();
    rusqlite::Connection::open(x.w.home.store_path())
        .unwrap()
        .execute(
            "UPDATE backlog_items SET task_id = ?1 WHERE id = ?2",
            rusqlite::params![task.id.0, x.next],
        )
        .unwrap();
    let refused = x.w.store.start_task(task.id, Actor::Tick).unwrap_err();
    assert!(
        matches!(
            refused,
            headwork_store::StoreError::Refused {
                refusal: Refusal::DependencyNotInstalled,
                ..
            }
        ),
        "{refused}"
    );
    x.w.store
        .mark_dependency_installed(x.dep, Actor::Tick)
        .unwrap();
    x.w.store.start_task(task.id, Actor::Tick).unwrap();
}

#[test]
fn an_input_ask_counts_as_waiting_on_the_user_and_is_not_answered_by_the_desk() {
    use headwork::ops::answer::answer;
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let ask = w
        .store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session),
                kind: headwork_core::AskKind::Input,
                question: "Dictate the next chunk".to_owned(),
                options: Vec::new(),
                header: Some("Input".to_owned()),
            },
            Actor::Hook,
        )
        .unwrap();
    assert!(
        w.store.open_ask_for_task(task.id).unwrap().is_some(),
        "the task has an open ask"
    );
    let env = env_as!(w, Actor::User);
    let refused = answer(&mut w.store, &env, ask, "1").unwrap_err();
    let text = refused.to_string();
    assert!(text.contains("typing in the worker's pane"), "{text}");
    assert!(
        w.store.open_ask_for_task(task.id).unwrap().is_some(),
        "still open"
    );
}

#[test]
fn the_tick_frees_the_slot_of_a_session_waiting_on_an_input_ask() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    w.store
        .open_ask(
            &headwork_store::NewAsk {
                task_id: Some(task.id),
                session_id: Some(session),
                kind: headwork_core::AskKind::Input,
                question: "Dictate the next chunk".to_owned(),
                options: Vec::new(),
                header: Some("Input".to_owned()),
            },
            Actor::Hook,
        )
        .unwrap();
    assert_eq!(live_and_waiting(&w), (1, 0), "counted before the tick");
    run_tick(&mut w);
    assert_eq!(live_and_waiting(&w), (0, 1), "the tick marked it waiting");
}

#[test]
fn a_full_pass_reads_the_host_listings_once_between_pane_changing_calls() {
    let mut w = world();
    for slug in ["one", "two", "three"] {
        working(&mut w, slug);
    }
    run_tick(&mut w);
    let before = w.host.host_reads();
    run_tick(&mut w);
    let reads = w.host.host_reads() - before;
    assert_eq!(
        reads, 1,
        "host reads in a quiet pass of three running tasks (7 without the pass snapshot)"
    );
}

fn in_progress_item(w: &mut World) -> i64 {
    use headwork_core::backlog::{BacklogActor, BacklogDraft, BacklogStatus, MoveVia, Target};
    use headwork_store::BacklogMove;
    let mut draft = BacklogDraft::from_line("demo", "Nothing works on it");
    draft.status = BacklogStatus::Backlog;
    let id = w.store.add_backlog_item(&draft, Actor::User).unwrap().id;
    let start = BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
        .with_via(MoveVia::Spawn);
    w.store.move_backlog_item(id, &start).unwrap();
    id
}

fn headwork_output(w: &World, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env("HEADWORK_HOME", w.home.root())
        .env("HEADWORK_CLAUDE_JSON", w.home.root().join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", w.home.root().join(".claude"))
        .output_logged()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn an_item_in_progress_with_no_task_is_on_the_board_and_in_the_digest_until_a_task_starts() {
    use headwork_core::backlog::{BacklogActor, MoveVia, Target};
    use headwork_store::BacklogMove;
    let mut w = world();
    std::fs::write(w.home.root().join("config.toml"), &w.config_text).unwrap();
    let id = in_progress_item(&mut w);
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::ItemStranded)
            .unwrap()
            .is_empty(),
        "not before an hour"
    );
    db(&w)
        .execute_batch(
            "UPDATE events SET at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 hours') WHERE type = 'backlog-moved';
             UPDATE backlog_items SET created_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 hours'),
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-2 hours');",
        )
        .unwrap();
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::ItemStranded, Status::Standing)),
        "{:?}",
        rules(&report)
    );
    assert_eq!(
        w.store.open_finding_keys(FindingId::ItemStranded).unwrap(),
        [format!("item-stranded:{id}")]
    );
    let way_out = format!("#{id} is in progress with no task: `headwork backlog retry {id}`");
    for command in ["board", "digest"] {
        let text = headwork_output(&w, &[command]);
        assert!(text.contains(&way_out), "{command}: {text}");
    }

    let task = spawn_task(&mut w, "rescue");
    let link = BacklogMove {
        link: Some(task.id),
        ..BacklogMove::new(Target::InProgress, BacklogActor::User, Actor::User, true)
            .with_via(MoveVia::Spawn)
    };
    w.store.move_backlog_item(id, &link).unwrap();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::ItemStranded)
            .unwrap()
            .is_empty(),
        "cleared once a task works on it"
    );
}

#[test]
fn a_fast_pass_sends_the_states_again_when_a_client_appears() {
    let mut w = world();
    w.config.machine.zellij_sidebar = true;
    let (task, _) = working(&mut w, "sand");
    let surface = w
        .store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    w.host.set_clients(&surface, &[1]);
    let mut cache = TickCache::default();
    run_pass(&mut w, Pass::Fast, &mut cache);
    run_pass(&mut w, Pass::Fast, &mut cache);
    assert_eq!(w.host.shown_states().len(), 1);
}

#[test]
fn a_hidden_session_is_one_finding_and_its_tasks_are_not_lost() {
    let mut w = world_extra(false, LEADS);
    let lead = spawn_task(&mut w, "plan");
    let child = sleeper();
    let pid = child.id();
    w.children.push(child);
    start(&mut w, &lead, pid, pid);
    let (part, _) = working_part(&mut w, &lead, "review");
    let quiet = run_tick(&mut w);
    assert!(quiet.lines.is_empty(), "{:?}", quiet.lines);
    let row = w.store.session_of(lead.id).unwrap().unwrap();
    let workspace = row.host_workspace.unwrap();
    let names = [
        row.rc_name,
        w.store.session_of(part.id).unwrap().unwrap().rc_name,
    ];
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace.clone()),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
    for pass in 0..2 {
        let report = run_tick(&mut w);
        assert_eq!(
            rules(&report),
            [(FindingId::HiddenSession, Status::Standing)],
            "pass {pass}: {:?}",
            report.lines
        );
        let detail = &report.lines[0].detail;
        assert!(
            names.iter().all(|name| detail.contains(name.as_str())),
            "{names:?} in {detail}"
        );
        assert_eq!(
            state(&w, &lead),
            TaskState::Working,
            "pass {pass}: the lead"
        );
        assert_eq!(
            state(&w, &part),
            TaskState::Working,
            "pass {pass}: the part"
        );
    }
    assert_eq!(
        w.store.open_finding_keys(FindingId::HiddenSession).unwrap(),
        [format!("hidden-session:{workspace}")]
    );
    assert_eq!(told(&w, "administrator console"), 1, "{:?}", w.host.calls());
    assert_eq!(count(&w, "tick-error"), 0, "no stage failed");
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .is_empty(),
        "no tick error"
    );
    w.host.end_hidden();
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::HiddenSession)
            .unwrap()
            .is_empty(),
        "cleared"
    );
    assert_ne!(state(&w, &lead), TaskState::Working, "now it is gone");
}

fn hide_pane_of(w: &World, task: &Task) {
    let workspace = w
        .store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_workspace
        .unwrap();
    w.host.hide(
        &WorkspaceId(workspace.clone()),
        UnreachableSession {
            listed: "0123456789ab".to_owned(),
            cached_name: Some(workspace),
            shares_name: false,
            command: "zellij delete-session --force 0123456789ab".to_owned(),
        },
    );
}

fn assert_no_tick_error(w: &World) {
    assert_eq!(count(w, "tick-error"), 0, "no stage failed");
    assert!(
        w.store
            .open_finding_keys(FindingId::TickError)
            .unwrap()
            .is_empty(),
        "no tick error"
    );
}

#[test]
fn a_trust_prompt_read_of_a_hidden_pane_is_no_tick_error() {
    let mut w = world();
    let task = spawn_task(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    hide_pane_of(&w, &task);
    run_tick(&mut w);
    let read = format!("read-screen {surface} 40");
    assert!(w.host.calls().contains(&read), "{:?}", w.host.calls());
    assert_no_tick_error(&w);
    assert_eq!(state(&w, &task), TaskState::Spawning);
}

#[test]
fn a_stuck_read_of_a_hidden_pane_is_no_tick_error() {
    let mut w = world();
    let (task, _) = working(&mut w, "sand");
    let surface = trust_surface(&w, &task);
    later(&w, 21);
    hide_pane_of(&w, &task);
    run_tick(&mut w);
    let read = format!("read-screen {surface} 60");
    assert!(w.host.calls().contains(&read), "{:?}", w.host.calls());
    assert_no_tick_error(&w);
    assert_eq!(state(&w, &task), TaskState::Working);
}

#[test]
fn a_task_in_a_hidden_session_waits_for_its_second_start_and_a_later_task_gets_its_own() {
    let mut w = world_extra(false, WORKSPACES);
    let sand = spawn_task(&mut w, "sand");
    let rock = spawn_task(&mut w, "rock");
    hide_pane_of(&w, &sand);
    overdue_tick(&mut w);
    assert_eq!(state(&w, &sand), TaskState::Spawning, "held");
    let retries = events_named(&w, "launch-retry");
    assert_eq!(retries.len(), 1, "{retries:?}");
    assert_eq!(retries[0].task_id, Some(rock.id), "{retries:?}");
    assert_no_tick_error(&w);
}

#[test]
fn closing_finishes_a_gone_pane_that_a_hidden_session_of_unknown_name_might_hold() {
    let mut w = world_extra(false, "\n[layout]\nmode = \"workspaces\"\n");
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let surface = w
        .store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_surface
        .unwrap();
    let surface = SurfaceId(surface);
    w.host.close_surface(&surface).unwrap();
    w.host.doubt(&surface);
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed, "closed");
    assert_no_tick_error(&w);
}

#[test]
fn closing_goes_on_past_a_task_in_a_hidden_session() {
    let mut w = world_extra(false, "\n[layout]\nmode = \"workspaces\"\n");
    let hidden = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let later_task = closing_with(&mut w, "snow", FAKE_PID_BASE + 2);
    hide_pane_of(&w, &hidden);
    run_tick(&mut w);
    assert_eq!(
        state(&w, &hidden),
        TaskState::Closed,
        "its processes are gone, so it does not wait for its session"
    );
    assert_eq!(count(&w, "pane-left-unknown"), 1, "logged");
    assert_eq!(state(&w, &later_task), TaskState::Closed, "closed");
    assert_no_tick_error(&w);
}

#[test]
fn a_new_client_sends_the_states_of_the_reachable_sessions_past_a_hidden_one() {
    let mut w = world_extra(false, "\n[layout]\nmode = \"workspaces\"\n");
    w.config.machine.zellij_sidebar = true;
    let (hidden, _) = working(&mut w, "sand");
    let (seen, _) = working(&mut w, "snow");
    let surface = trust_surface(&w, &seen);
    hide_pane_of(&w, &hidden);
    w.host.set_clients(surface.as_str(), &[1]);
    run_pass(&mut w, Pass::Fast, &mut TickCache::default());
    let shown: Vec<SurfaceId> = w
        .host
        .shown_states()
        .into_iter()
        .map(|(surface, _)| surface)
        .collect();
    assert_eq!(shown, [surface]);
    assert_no_tick_error(&w);
}

const WORKSPACES: &str = "\n[layout]\nmode = \"workspaces\"\n";

fn workspace_of(w: &World, task: &Task) -> WorkspaceId {
    WorkspaceId(
        w.store
            .session_of(task.id)
            .unwrap()
            .unwrap()
            .host_workspace
            .unwrap(),
    )
}

/// Makes reading the task's newest session fail, as a damaged row does.
fn corrupt_session(w: &World, task: &Task) {
    sql_for(
        w,
        &format!(
            "UPDATE sessions SET launcher_image = X'00' WHERE task_id = {}",
            task.id.0
        ),
    );
}

/// Makes reading the task's row fail.
fn corrupt_task(w: &World, task: &Task) {
    sql_for(
        w,
        &format!(
            "UPDATE tasks SET brief_path = X'00' WHERE id = {}",
            task.id.0
        ),
    );
}

fn tick_error_keys(w: &World) -> Vec<String> {
    w.store.open_finding_keys(FindingId::TickError).unwrap()
}

fn assert_tick_error(w: &World, stage: &str, task: &Task) {
    let key = format!("tick-error:{stage}:{}", task.id);
    let keys = tick_error_keys(w);
    assert!(keys.contains(&key), "{key} in {keys:?}");
}

#[test]
fn a_second_start_that_fails_for_one_task_still_handles_the_next() {
    let mut w = world_extra(true, WORKSPACES);
    let sand = spawn_task(&mut w, "sand");
    let rock = spawn_task(&mut w, "rock");
    let theirs = workspace_of(&w, &rock);
    w.host.fail_workspace(&workspace_of(&w, &sand));
    overdue_tick(&mut w);
    let close = format!("close-workspace {theirs}");
    assert!(w.host.calls().contains(&close), "{:?}", w.host.calls());
    let retries = events_named(&w, "launch-retry");
    assert_eq!(retries.len(), 1, "{retries:?}");
    assert_eq!(retries[0].task_id, Some(rock.id), "{retries:?}");
    assert_eq!(state(&w, &sand), TaskState::Spawning, "tried next time");
    assert_tick_error(&w, "starts", &sand);
}

#[test]
fn a_lost_session_check_that_fails_for_one_task_still_marks_the_others_and_the_machine_loss() {
    for failing in [0, 2] {
        let mut w = world_extra(false, WORKSPACES);
        let tasks: Vec<Task> = ["sand", "clay", "silt"]
            .into_iter()
            .map(|slug| working(&mut w, slug).0)
            .collect();
        for task in &tasks {
            close_pane(&w, task);
        }
        w.host.fail_workspace(&workspace_of(&w, &tasks[failing]));
        run_tick(&mut w);
        for (at, task) in tasks.iter().enumerate() {
            let expected = if at == failing {
                TaskState::Working
            } else {
                TaskState::Interrupted
            };
            assert_eq!(state(&w, task), expected, "failing {failing}, task {at}");
        }
        assert_eq!(count(&w, "machine-loss"), 1, "failing {failing}");
        assert_tick_error(&w, "lost-sessions", &tasks[failing]);
    }
}

#[test]
fn an_auto_resume_that_errs_for_one_task_still_resumes_the_next() {
    for corrupt in [corrupt_session, corrupt_task] {
        let mut w = world_extra(false, WORKSPACES);
        let sand = lost_task(&mut w, "sand");
        let rock = lost_task(&mut w, "rock");
        interrupted_for(&w, &sand, 700);
        interrupted_for(&w, &rock, 700);
        corrupt(&w, &sand);
        run_tick(&mut w);
        assert_eq!(state(&w, &rock), TaskState::Spawning, "resumed");
        assert_tick_error(&w, "auto-resumes", &sand);
    }
}

#[test]
fn a_merged_grace_that_fails_for_one_task_still_closes_the_next() {
    let mut w = world();
    let sand = merged(&mut w, "sand");
    let rock = merged(&mut w, "rock");
    for task in [&sand, &rock] {
        let session = w.store.session_of(task.id).unwrap().unwrap();
        reported(&w, task, &session.id);
    }
    corrupt_session(&w, &sand);
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_ne!(state(&w, &rock), TaskState::Merged, "closing");
    assert_tick_error(&w, "merged-grace", &sand);
}

#[test]
fn a_merged_idle_that_fails_for_one_task_still_reports_the_next() {
    let mut w = world();
    let sand = merged(&mut w, "sand");
    merged(&mut w, "rock");
    corrupt_task(&w, &sand);
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::MergedIdle).unwrap(),
        ["merged-idle:demo-rock"]
    );
    assert_tick_error(&w, "merged-idle", &sand);
}

#[test]
fn a_task_whose_step_fails_keeps_its_open_finding_until_the_step_succeeds() {
    let mut w = world();
    let task = merged(&mut w, "sand");
    w.limits.merged_idle = 0;
    run_tick(&mut w);
    let brief = w.store.task(task.id).unwrap().brief_path;
    corrupt_task(&w, &task);
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::MergedIdle).unwrap(),
        ["merged-idle:demo-sand"],
        "not swept"
    );
    assert_tick_error(&w, "merged-idle", &task);
    db(&w)
        .execute(
            "UPDATE tasks SET brief_path = ?1 WHERE id = ?2",
            rusqlite::params![brief, task.id.0],
        )
        .unwrap();
    run_tick(&mut w);
    assert!(tick_error_keys(&w).is_empty(), "{:?}", tick_error_keys(&w));
}

#[test]
fn a_reported_done_step_that_fails_for_one_task_still_closes_the_next() {
    let mut w = world();
    let (sand, sand_session) = working(&mut w, "sand");
    let (rock, rock_session) = working(&mut w, "rock");
    reported(&w, &sand, &sand_session);
    reported(&w, &rock, &rock_session);
    corrupt_session(&w, &sand);
    w.limits.merged_grace = 0;
    run_tick(&mut w);
    assert_eq!(state(&w, &rock), TaskState::Closing);
    assert_tick_error(&w, "reported-done", &sand);
}

#[test]
fn a_close_that_fails_for_one_task_still_finishes_the_next() {
    let mut w = world_extra(false, WORKSPACES);
    let sand = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let rock = closing_with(&mut w, "rock", FAKE_PID_BASE + 2);
    w.host.fail_workspace(&workspace_of(&w, &sand));
    run_tick(&mut w);
    assert_eq!(state(&w, &sand), TaskState::Closing);
    assert_eq!(state(&w, &rock), TaskState::Closed);
    assert_tick_error(&w, "closing", &sand);
}

#[test]
fn a_part_check_that_fails_for_one_part_still_reports_the_next() {
    let mut w = world_extra(false, LEADS);
    let lead = spawn_task(&mut w, "plan");
    let (first, _) = working_part(&mut w, &lead, "one");
    let (second, _) = working_part(&mut w, &lead, "two");
    w.store
        .transition(lead.id, &Trigger::SpawnTimedOut, Actor::Tick)
        .unwrap();
    corrupt_task(&w, &first);
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::OrphanPart).unwrap(),
        [format!("orphan-part:{}", second.name)]
    );
    assert_tick_error(&w, "parts", &first);
}

/// The key of the `tick-error` of a session that cannot be read.
fn session_key(workspace: &WorkspaceId) -> String {
    format!("tick-error:session:{}", workspace.as_str())
}

#[test]
fn an_unreadable_session_interrupts_nothing_and_stands_until_it_reads_again() {
    for workspace_recorded in [true, false] {
        let mut w = world_extra(false, WORKSPACES);
        let (sand, _) = working(&mut w, "sand");
        let (rock, _) = working(&mut w, "rock");
        let unread = workspace_of(&w, &sand);
        if !workspace_recorded {
            sql_for(
                &w,
                &format!(
                    "UPDATE sessions SET host_workspace = NULL WHERE task_id = {}",
                    sand.id.0
                ),
            );
        }
        close_pane(&w, &rock);
        w.host.fail_listing(&unread, "`list-panes` timed out");
        for pass in 0..2 {
            run_tick(&mut w);
            assert_eq!(
                state(&w, &sand),
                TaskState::Working,
                "recorded {workspace_recorded}, pass {pass}"
            );
            assert_eq!(state(&w, &rock), TaskState::Interrupted, "pass {pass}");
            assert_eq!(tick_error_keys(&w), [session_key(&unread)], "pass {pass}");
        }
        w.host.heal_listing(&unread);
        run_tick(&mut w);
        assert!(tick_error_keys(&w).is_empty(), "{:?}", tick_error_keys(&w));
        assert_eq!(state(&w, &sand), TaskState::Working, "still there");
    }
}

#[test]
fn a_close_in_an_unreadable_session_finishes_when_its_processes_are_gone() {
    let mut w = world_extra(false, WORKSPACES);
    let task = closing_with(&mut w, "sand", FAKE_PID_BASE);
    let unread = workspace_of(&w, &task);
    w.host.fail_listing(&unread, "unparsable");
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closed);
    assert_eq!(count(&w, "pane-left-unknown"), 1, "logged");
    assert!(
        !w.host.calls().iter().any(|call| call.starts_with("close-")),
        "the pane is left to the host: {:?}",
        w.host.calls()
    );
    assert_eq!(tick_error_keys(&w), [session_key(&unread)]);
}

#[test]
fn a_close_in_an_unreadable_session_is_left_alone_inside_the_hand_off_grace() {
    let mut w = world_extra(false, WORKSPACES);
    let mut child = sleeper();
    let task = closing_with(&mut w, "sand", child.id());
    w.host.fail_listing(&workspace_of(&w, &task), "timed out");
    run_tick(&mut w);
    assert_eq!(state(&w, &task), TaskState::Closing);
    assert_eq!(count(&w, "pane-left-unknown"), 0);
    assert!(is_alive(child.id()).unwrap(), "inside the hand-off grace");
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn a_failed_task_keeps_no_open_finding_of_a_stage_that_did_not_fail() {
    let mut w = world_extra(false, WORKSPACES);
    let (task, _) = working(&mut w, "sand");
    w.store
        .raise_finding(
            "merged-idle:demo-sand",
            FindingId::MergedIdle,
            Some(task.id),
            &serde_json::json!({}),
            Actor::Tick,
        )
        .unwrap();
    w.host.fail_workspace(&workspace_of(&w, &task));
    run_tick(&mut w);
    assert_tick_error(&w, "lost-sessions", &task);
    assert!(
        w.store
            .open_finding_keys(FindingId::MergedIdle)
            .unwrap()
            .is_empty(),
        "stale, so swept by its own stage"
    );
}

#[test]
fn an_orphan_pane_finding_stands_while_a_session_is_unread() {
    let mut w = world_extra(false, WORKSPACES);
    let (task, _) = working(&mut w, "sand");
    let pane = w
        .host
        .add_foreign_pane("elsewhere", "demo/stray", FAKE_PID_BASE);
    run_tick(&mut w);
    let open = w.store.open_finding_keys(FindingId::OrphanPane).unwrap();
    assert_eq!(open, [format!("orphan-pane:{}", pane.surface)]);
    w.host.exit(&pane.agent);
    let unread = workspace_of(&w, &task);
    w.host.fail_listing(&unread, "timed out");
    run_tick(&mut w);
    assert_eq!(
        w.store.open_finding_keys(FindingId::OrphanPane).unwrap(),
        open,
        "not swept"
    );
    w.host.heal_listing(&unread);
    run_tick(&mut w);
    assert!(
        w.store
            .open_finding_keys(FindingId::OrphanPane)
            .unwrap()
            .is_empty(),
        "swept once every session reads"
    );
}

#[test]
fn a_trust_prompt_check_that_fails_for_one_task_still_asks_about_the_next() {
    let mut w = world_extra(false, WORKSPACES);
    let sand = spawn_task(&mut w, "sand");
    let rock = spawn_task(&mut w, "rock");
    for task in [&sand, &rock] {
        let surface = trust_surface(&w, task);
        w.host.set_screen(&surface, TRUST_SCREEN);
    }
    run_tick(&mut w);
    let standing = w.store.open_finding_keys(FindingId::TrustPrompt).unwrap();
    assert_eq!(standing.len(), 2, "{standing:?}");
    let ask = w.store.topic_ask(rock.id, "trust").unwrap().unwrap();
    w.store
        .supersede_ask(
            ask.id,
            rock.id,
            Actor::Tick,
            headwork_store::SupersedeReason::QuestionGone,
        )
        .unwrap();
    w.store.set_ask_topic(ask.id, "trust-done").unwrap();
    corrupt_session(&w, &sand);
    run_tick(&mut w);
    assert!(
        w.store.topic_ask(rock.id, "trust").unwrap().is_some(),
        "asked again"
    );
    let mut open = w.store.open_finding_keys(FindingId::TrustPrompt).unwrap();
    open.sort();
    let mut expected = standing;
    expected.sort();
    assert_eq!(open, expected, "the failed task keeps its finding");
    assert_tick_error(&w, "trust-prompts", &sand);
}

#[test]
fn a_title_that_fails_for_one_task_still_titles_the_next() {
    let mut w = world_extra(false, WORKSPACES);
    let (sand, _) = working(&mut w, "sand");
    let (rock, _) = working(&mut w, "rock");
    let surface = trust_surface(&w, &rock);
    std::fs::remove_file(w.home.root().join("titles.json")).unwrap();
    let renames = |w: &World| {
        w.host
            .calls()
            .iter()
            .filter(|call| call.starts_with(&format!("rename-surface {surface} ")))
            .count()
    };
    let before = renames(&w);
    corrupt_task(&w, &sand);
    run_tick(&mut w);
    assert_eq!(renames(&w), before + 1, "{:?}", w.host.calls());
    assert_tick_error(&w, "titles", &sand);
}

#[test]
fn a_pull_request_check_that_fails_for_one_task_still_looks_up_and_reconciles_the_next() {
    let mut w = world();
    let (sand, _) = working(&mut w, "sand");
    let (rock, _) = working(&mut w, "rock");
    w.git.set("sand", pr(PrState::Open));
    w.git.set("rock", second_pr(PrState::Open));
    run_tick(&mut w);
    assert_eq!(state(&w, &rock), TaskState::InReview);
    corrupt_task(&w, &sand);
    w.git.set("rock", second_pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(
        w.git.prefetched().last().unwrap(),
        &[second_pr(PrState::Open).url],
        "the readable task's pull request is still looked up"
    );
    assert_eq!(state(&w, &rock), TaskState::Merged);
    assert_tick_error(&w, "pull-requests", &sand);
}

fn refuse_write(w: &World, name: &str, operation: &str, when: &str) {
    sql_for(
        w,
        &format!(
            "CREATE TRIGGER {name} BEFORE {operation} WHEN {when} BEGIN SELECT RAISE(FAIL, 'refused'); END"
        ),
    );
}

fn queued_task(w: &mut World, slug: &str, depends_on: Option<headwork_store::TaskId>) -> Task {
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
            close: headwork_core::CloseMode::Confirm,
            review: None,
            decision: None,
            merge: headwork_core::MergeMode::Ask,
        },
        brief_path: w.brief.display().to_string(),
        depends_on,
        permission_mode: PermissionMode::Auto,
        shape: TaskShape::Plain,
        holds: headwork_core::backlog::TaskHolds::default(),
    };
    w.store.create_task(&w.config, &new, Actor::User).unwrap()
}

#[test]
fn a_queued_task_that_cannot_be_read_still_lets_the_next_one_start() {
    let mut w = world();
    let sand = queued_task(&mut w, "sand", None);
    let rock = queued_task(&mut w, "rock", None);
    corrupt_task(&w, &sand);
    let report = run_tick(&mut w);
    assert_eq!(state(&w, &rock), TaskState::Spawning);
    assert_tick_error(&w, "queue", &sand);
    assert_eq!(report.started.len(), 2, "{:?}", report.started);
}

#[test]
fn a_dead_dependency_that_cannot_be_judged_for_one_task_is_still_told_of_the_next() {
    let mut w = world();
    let gone = spawn_task(&mut w, "engine");
    let sand = queued_task(&mut w, "sand", Some(gone.id));
    let rock = queued_task(&mut w, "rock", Some(gone.id));
    w.store.drop_task(gone.id, Actor::User).unwrap();
    corrupt_task(&w, &sand);
    run_tick(&mut w);
    assert_eq!(
        w.store
            .open_finding_keys(FindingId::DeadDependency)
            .unwrap(),
        [format!("dead-dependency:{}:{}", rock.id.0, gone.id.0)]
    );
    assert_tick_error(&w, "dead-dependencies", &sand);
}

#[test]
fn a_task_whose_folder_cannot_be_worked_out_still_leaves_the_disks_watched() {
    let mut w = world_with(true);
    let (sand, _) = working(&mut w, "sand");
    working(&mut w, "rock");
    corrupt_task(&w, &sand);
    run_tick(&mut w);
    assert_tick_error(&w, "live-dirs", &sand);
    let keys = tick_error_keys(&w);
    assert!(
        !keys.contains(&"tick-error:stage:disks".to_owned()),
        "{keys:?}"
    );
}

#[test]
fn a_dependency_that_cannot_be_looked_up_still_lets_the_next_one_count_as_merged() {
    let mut w = world();
    let mut deps = Vec::new();
    for (slug, number) in [("first", 48), ("other", 49)] {
        let task = spawn_task(&mut w, slug);
        w.store
            .record_pr(
                task.id,
                &PrSeen {
                    repo: "acme/demo",
                    number,
                    url: &format!("https://github.com/acme/demo/pull/{number}"),
                    state: "open",
                },
                Actor::Worker,
            )
            .unwrap();
        w.store
            .transition(task.id, &Trigger::ForceClose, Actor::User)
            .unwrap();
        deps.push(task);
    }
    queued_task(&mut w, "waits-first", Some(deps[0].id));
    let waits = queued_task(&mut w, "waits-other", Some(deps[1].id));
    w.git.set(
        "other",
        PrInfo {
            repo: "acme/demo".to_owned(),
            number: 49,
            url: "https://github.com/acme/demo/pull/49".to_owned(),
            state: PrState::Merged,
            created_at: None,
            facts: headwork_core::PrFacts::default(),
        },
    );
    corrupt_task(&w, &deps[0]);
    run_tick(&mut w);
    assert_eq!(state(&w, &waits), TaskState::Spawning);
}

#[test]
fn an_ask_reminder_that_fails_for_one_task_still_reminds_of_the_next() {
    let mut w = world();
    let (sand, first) = working(&mut w, "sand");
    let (rock, second) = working(&mut w, "rock");
    open_ask(&mut w, &sand, &first);
    open_ask(&mut w, &rock, &second);
    w.limits.ask_remind = 0;
    corrupt_task(&w, &sand);
    let report = run_tick(&mut w);
    assert!(
        rules(&report).contains(&(FindingId::AskStale, Status::Applied)),
        "{:?}",
        report.lines
    );
    assert!(notified(&w, "demo-rock has waited"), "{:?}", w.host.calls());
    assert_tick_error(&w, "asks", &sand);
}

#[test]
fn a_waiting_mark_that_cannot_be_written_for_one_task_still_marks_the_next() {
    let mut w = world();
    let (sand, first) = working(&mut w, "sand");
    let (rock, second) = working(&mut w, "rock");
    for session in [&first, &second] {
        sql_for(
            &w,
            &format!("UPDATE sessions SET waiting_since = 'then' WHERE id = '{session}'"),
        );
    }
    refuse_write(
        &w,
        "keep_mark",
        "UPDATE OF waiting_since ON sessions",
        &format!("OLD.task_id = {}", sand.id.0),
    );
    run_tick(&mut w);
    assert!(!waits(&w, &rock), "rechecked");
    assert_tick_error(&w, "waiting", &sand);
}

#[test]
fn a_lost_job_that_cannot_be_settled_still_settles_the_next() {
    let mut w = world();
    let (task, session) = working(&mut w, "sand");
    let first = lost_candidate(&mut w, &task, &session, "one", false);
    let second = lost_candidate(&mut w, &task, &session, "two", false);
    refuse_write(
        &w,
        "keep_job",
        "UPDATE ON jobs",
        &format!("OLD.id = {first}"),
    );
    run_tick(&mut w);
    assert_ne!(
        w.store.job(second).unwrap().unwrap().state,
        headwork_core::JobState::Running
    );
    let keys = tick_error_keys(&w);
    assert!(
        keys.contains(&format!("tick-error:lost-jobs:{first}")),
        "{keys:?}"
    );
}

#[test]
fn a_failed_review_whose_lead_cannot_be_read_still_stands_for_the_next() {
    let mut w = world_extra(false, "\n[reviews]\nenabled = true\n");
    let (sand, _) = working(&mut w, "sand");
    let (rock, _) = working(&mut w, "rock");
    for task in [&sand, &rock] {
        w.store
            .request_review(
                task.id,
                "code",
                headwork_core::review::Level::Standard,
                "",
                Actor::Hook,
            )
            .unwrap();
    }
    sql_for(&w, "UPDATE reviews SET state = 'failed'");
    corrupt_task(&w, &sand);
    run_tick(&mut w);
    let review = w.store.reviews_of(rock.id).unwrap().pop().unwrap();
    assert_eq!(
        w.store.open_finding_keys(FindingId::ReviewFailed).unwrap(),
        [format!("review-failed:{}", review.id)]
    );
    assert_tick_error(&w, "reviews", &sand);
}

#[test]
fn a_sidebar_state_that_cannot_be_read_for_one_session_still_sends_the_next() {
    let mut w = world();
    w.config.machine.zellij_sidebar = true;
    let (_, first) = working(&mut w, "sand");
    let (rock, _) = working(&mut w, "rock");
    sql_for(
        &w,
        &format!("UPDATE sessions SET conversation_id = X'00' WHERE id = '{first}'"),
    );
    let surface = surface(&w, &rock);
    w.host.set_clients(
        surface
            .as_str()
            .rsplit_once(':')
            .map_or(surface.as_str(), |it| it.0),
        &[7],
    );
    run_tick(&mut w);
    let keys = tick_error_keys(&w);
    assert!(
        keys.contains(&format!("tick-error:sidebar:{first}")),
        "{keys:?}"
    );
    assert!(
        !keys.contains(&"tick-error:stage:sidebar".to_owned()),
        "{keys:?}"
    );
}

#[test]
fn a_named_item_that_cannot_be_finished_still_finishes_the_next() {
    let mut w = world();
    working(&mut w, "sand");
    let ids = add_demo_items(&mut w, &["Named", "Also named"]);
    w.git.set_text(
        "https://github.com/acme/demo/pull/7",
        &format!("feat: sand\n\n(backlog #{}, #{})", ids[0], ids[1]),
    );
    refuse_write(
        &w,
        "keep_item",
        "UPDATE ON backlog_items",
        &format!("OLD.id = {}", ids[0]),
    );
    w.git.set("sand", pr(PrState::Merged));
    run_tick(&mut w);
    assert_eq!(
        item_status(&w, ids[1]),
        headwork_core::backlog::BacklogStatus::Done
    );
    assert_eq!(count(&w, "pr-names-read"), 0, "read again next time");
}

#[test]
fn an_installed_check_that_cannot_be_recorded_for_one_item_still_checks_the_next() {
    use headwork_core::backlog::{BacklogActor, DepNeeds, Target};
    let mut x = installed_world(true);
    let ids = add_demo_items(&mut x.w, &["Second dependency", "Second dependent"]);
    x.w.store
        .add_backlog_dependencies_needing(ids[1], &[ids[0]], DepNeeds::Installed, Actor::User, None)
        .unwrap();
    let task = spawn_task(&mut x.w, "rock");
    worked_by(&x.w, ids[0], &task);
    let done =
        headwork_store::BacklogMove::new(Target::Done, BacklogActor::User, Actor::User, true);
    x.w.store.move_backlog_item(ids[0], &done).unwrap();
    record_merged(&mut x.w, &task, "acme/demo", 8);
    installed_event(&x.w, &x.base);
    refuse_write(
        &x.w,
        "keep_dep",
        "UPDATE ON backlog_deps",
        &format!("OLD.depends_on_id = {}", x.dep),
    );
    run_tick(&mut x.w);
    let keys = install_error_keys(&x.w);
    for dep in [x.dep, ids[0]] {
        assert!(
            keys.contains(&format!("tick-error:installs:{dep}")),
            "{keys:?}"
        );
    }
}

#[path = "tick/needs_you.rs"]
mod needs_you;

const fn injection(version: i64) -> headwork_store::Injection<'static> {
    headwork_store::Injection {
        version,
        how: headwork_store::RulesSent::Whole,
        strings: &[0],
        at_start: true,
    }
}

#[test]
fn the_tick_sends_a_sidebar_state_again_only_when_its_second_line_changed() {
    let mut w = world_extra(false, WORKSPACES);
    w.config.machine.zellij_sidebar = true;
    let (task, session) = working(&mut w, "sand");
    w.store
        .append_event(
            Actor::Hook,
            Some(task.id),
            Some(&session),
            "prompt",
            &serde_json::json!({}),
        )
        .unwrap();
    headwork::ops::sidebar::send(&w.store, &w.config, &w.host, w.home.root(), &session);
    let lines = |w: &World| -> Vec<String> {
        w.host
            .shown_states()
            .into_iter()
            .map(|(_, state)| state.task)
            .collect()
    };
    let mut cache = TickCache::default();
    run_pass(&mut w, Pass::Fast, &mut cache);
    assert_eq!(lines(&w), ["demo \u{b7} building"], "nothing changed");
    w.store
        .record_pr(
            task.id,
            &PrSeen {
                repo: "o/r",
                number: 7,
                url: "https://github.com/o/r/pull/7",
                state: "open",
            },
            Actor::Tick,
        )
        .unwrap();
    for _ in 0..2 {
        run_pass(&mut w, Pass::Fast, &mut cache);
        assert_eq!(
            lines(&w),
            ["demo \u{b7} building", "demo \u{b7} PR 7 open"],
            "sent once for the change"
        );
    }
    assert_no_tick_error(&w);
}
