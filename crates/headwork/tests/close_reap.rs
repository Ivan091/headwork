//! Close, reap and queue order against the fake host, a temporary home and a temporary git repo.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::clean::{BranchOutcome, CleanOptions, clean};
use headwork::ops::close::{
    CLOSER_ASKS, SelfExit, close, finish, finish_after, reap, self_exit_after,
};
use headwork::ops::exit::{Asked, ExitTarget, ask};
use headwork::ops::helpers::add as add_helper;
use headwork::ops::spawn::{Outcome, Pumped, SpawnRequest, pump, spawn_shaped};
use headwork_adapters::host::fake::{FAKE_PID_BASE, FakeHost};
use headwork_adapters::host::{SurfaceId, TerminalHost};
use headwork_core::config::ParkPolicy;
use headwork_core::exit::ExitMode;
use headwork_core::{
    Actor, Config, JobMove, JobState, Model, ParkCause, PermissionMode, ProjectName, SessionState,
    Slug, TaskRequest, TaskState, Trigger,
};
use headwork_store::{EventFilter, NewJob, Place, Store, Task};

const EXE: &str = "S:/bin/headwork.exe";

struct World {
    main: PathBuf,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    dir: common::TestDir,
}

fn world() -> World {
    world_removing("builtin")
}

fn world_removing(remove: &str) -> World {
    world_of(remove, "")
}

/// A world as [`world_removing`] whose config ends with these lines.
fn world_of(remove: &str, extra: &str) -> World {
    world_graced(remove, extra, 2)
}

/// A world as [`world_of`] whose processes get `exit_grace_s` seconds to leave after each exit step.
fn world_graced(remove: &str, extra: &str, exit_grace_s: u32) -> World {
    let dir = common::tempdir();
    let main = dir.path().join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"{remove}\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nmain_only = [\"probe\"]\nallowed_repos = [\"acme/demo\"]\n\n\
         [watch]\nexit_grace_s = {exit_grace_s}\n{extra}"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(dir.path().join("home")))
        .unwrap()
        .with_claude_json(dir.path().join(".claude.json"))
        .with_claude_dir(dir.path().join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = dir.path().join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    World {
        dir,
        main,
        home,
        config,
        store,
        host: FakeHost::new(),
        brief,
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

fn spawn_task(w: &mut World, slug: &str, in_main: bool, keep: bool) -> (Task, Vec<Pumped>) {
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: if in_main { "probe" } else { "task" }.to_owned(),
            model: Some(Model::Haiku),
            effort: None,
            in_main,
            keep,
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
    spawn_shaped(
        &mut w.store,
        &env,
        &request,
        headwork_core::TaskShape::Plain,
    )
    .unwrap()
}

fn event_kinds(store: &Store, task: &Task) -> Vec<String> {
    store
        .events(EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

#[test]
fn briefs_hold_the_task_only_and_the_close_rules_come_with_the_plugin_hook() {
    let mut w = world();
    for (slug, keep) in [("sand", false), ("probe", true)] {
        let (task, _) = spawn_task(&mut w, slug, keep, keep);
        let brief = std::fs::read_to_string(w.home.brief_path(&task.name)).unwrap();
        assert!(!brief.contains("## Closing yourself"), "{brief}");
    }
}

#[test]
fn close_removes_brief_pane_and_worktree_then_marks_closed() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    assert!(worktree.is_dir(), "made");
    let rendered = headwork::ops::rules::rendered_path(&w.home, &task.name.to_string());
    std::fs::create_dir_all(rendered.parent().unwrap()).unwrap();
    std::fs::write(&rendered, "rules").unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert_eq!(report.pending, None, "nothing pending");
    assert!(!rendered.exists(), "rendered rules removed");
    assert!(!worktree.exists(), "worktree removed");
    assert!(!w.home.brief_path(&task.name).exists(), "brief removed");
    assert_eq!(
        w.host.calls().last().unwrap(),
        "close-workspace ws-1",
        "the empty workspace closes with its last pane: {:?}",
        w.host.calls()
    );
    let kinds = event_kinds(&w.store, &task);
    for kind in ["worktree-state", "transition"] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} in {kinds:?}");
    }
}

#[test]
fn a_close_leaves_a_pane_alone_that_the_host_numbered_again_and_a_new_place_clears_the_old_one() {
    let mut w = world();
    let (alpha, _) = spawn_task(&mut w, "alpha", false, false);
    let old = w.store.session_of(alpha.id).unwrap().unwrap();
    let workspace = old.host_workspace.clone().unwrap();
    let surface = old.host_surface.clone().unwrap();
    w.store
        .set_session_state(&old.id, SessionState::Gone, Actor::Tick)
        .unwrap();
    w.host.reset_numbering("elsewhere");
    let (beta, _) = spawn_task(&mut w, "beta", false, false);
    let fresh = w.store.session_of(beta.id).unwrap().unwrap();
    assert_eq!(
        fresh.host_surface.as_deref(),
        Some(surface.as_str()),
        "the host numbered the new pane like the old one"
    );
    let forgotten = w.store.session_of(alpha.id).unwrap().unwrap();
    assert_eq!(
        forgotten.host_surface, None,
        "placing beta cleared alpha's place"
    );
    assert_eq!(forgotten.host_workspace, None, "workspace too");
    w.store
        .set_session_place(
            &old.id,
            &Place {
                workspace: &workspace,
                surface: &surface,
                pane: None,
                kind: None,
            },
            Actor::Tick,
        )
        .unwrap();
    assert_eq!(
        w.store.session_of(beta.id).unwrap().unwrap().host_surface,
        None,
        "the newest placement takes the surface from a live session"
    );
    let env = env!(w);
    let report = close(&mut w.store, &env, alpha.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let panes = w.host.panes().unwrap();
    assert!(
        panes
            .iter()
            .any(|pane| pane.label == "demo/beta" && pane.running),
        "beta's pane still runs: {panes:?}"
    );
    assert!(
        !w.host.calls().iter().any(|call| call.starts_with("close-")),
        "nothing of beta closed: {:?}",
        w.host.calls()
    );
    let skipped: Vec<_> = w
        .store
        .events(EventFilter {
            task: Some(alpha.id),
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "stale-place-skipped")
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0].data["label"], "demo/beta", "{skipped:?}");
    assert_eq!(skipped[0].data["surface"], surface.as_str(), "{skipped:?}");
}

#[test]
fn a_host_session_reset_forgets_the_places_of_gone_sessions_in_it_only() {
    let mut w = world();
    let (alpha, _) = spawn_task(&mut w, "alpha", false, false);
    let (beta, _) = spawn_task(&mut w, "beta", false, false);
    let gone = w.store.session_of(alpha.id).unwrap().unwrap();
    let live = w.store.session_of(beta.id).unwrap().unwrap();
    for (session, surface) in [(&gone.id, "demo:1"), (&live.id, "demo:2")] {
        w.store
            .set_session_place(
                session,
                &Place {
                    workspace: "demo#0",
                    surface,
                    pane: None,
                    kind: None,
                },
                Actor::Tick,
            )
            .unwrap();
    }
    w.store
        .set_session_state(&gone.id, SessionState::Gone, Actor::Tick)
        .unwrap();
    assert_eq!(
        w.store.forget_gone_places_in("other").unwrap(),
        0,
        "another host session"
    );
    assert_eq!(
        w.store.forget_gone_places_in("demo").unwrap(),
        1,
        "the gone one"
    );
    let gone = w.store.session_of(alpha.id).unwrap().unwrap();
    assert_eq!((gone.host_surface, gone.host_workspace), (None, None));
    let live = w.store.session_of(beta.id).unwrap().unwrap();
    assert_eq!(
        live.host_surface.as_deref(),
        Some("demo:2"),
        "a live session keeps its place"
    );
}

#[test]
fn spawning_after_a_host_session_reset_forgets_the_gone_places_in_it_and_logs_it() {
    let mut w = world();
    let (alpha, _) = spawn_task(&mut w, "alpha", false, false);
    let old = w.store.session_of(alpha.id).unwrap().unwrap();
    w.store
        .set_session_place(
            &old.id,
            &Place {
                workspace: "demo#0",
                surface: "demo:7",
                pane: None,
                kind: None,
            },
            Actor::Tick,
        )
        .unwrap();
    w.store
        .set_session_state(&old.id, SessionState::Gone, Actor::Tick)
        .unwrap();
    w.host.reset_numbering("demo");
    let (beta, _) = spawn_task(&mut w, "beta", false, false);
    let forgotten = w.store.session_of(alpha.id).unwrap().unwrap();
    assert_eq!(
        forgotten.host_surface, None,
        "alpha's place went with the reset"
    );
    let events: Vec<_> = w
        .store
        .events(EventFilter {
            task: Some(beta.id),
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "host-places-forgotten")
        .collect();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].data["host_session"], "demo", "{events:?}");
    assert_eq!(events[0].data["sessions"], 1, "{events:?}");
}

fn update_triggers(store: &Store) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "update-triggered")
        .map(|event| event.data)
        .collect()
}

#[test]
fn closing_a_task_of_the_update_project_starts_no_update_whatever_the_config_says() {
    for extra in [
        "\n[update]\nenabled = true\nproject = \"demo\"\n",
        "\n[update]\nenabled = false\nproject = \"demo\"\n",
        "",
    ] {
        let mut w = world_of("builtin", extra);
        let (task, _) = spawn_task(&mut w, "sand", false, false);
        let env = env!(w);
        let report = close(&mut w.store, &env, task.id, None).unwrap();
        assert_eq!(report.state, TaskState::Closed, "{report:?}");
        assert!(update_triggers(&w.store).is_empty(), "{extra}");
    }
}

#[test]
fn a_remove_script_that_keeps_a_fresh_worktree_is_overruled_only_when_it_holds_no_work() {
    let mut w = world_removing("echo not merged into master >&2; exit 1");
    let (fresh, _) = spawn_task(&mut w, "fresh", false, false);
    let (worked, _) = spawn_task(&mut w, "worked", false, false);
    let worked_dir = w.dir.path().join("demo-worked");
    git(
        &worked_dir,
        &["commit", "-q", "--allow-empty", "-m", "work"],
    );
    let env = env!(w);
    let report = close(&mut w.store, &env, fresh.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(
        !w.dir.path().join("demo-fresh").exists(),
        "fresh worktree removed"
    );
    assert!(!branch_exists(&w.main, "fresh"), "its empty branch deleted");
    assert!(
        event_kinds(&w.store, &fresh)
            .iter()
            .any(|k| k == "worktree-removed-pristine"),
        "logged"
    );
    let report = close(&mut w.store, &env, worked.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(worked_dir.exists(), "a worktree with work stays");
}

#[test]
fn close_ends_the_sessions_and_jobs_of_the_task() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    w.store
        .set_session_state(&session.id, SessionState::Live, Actor::Hook)
        .unwrap();
    let argv = vec!["train".to_owned()];
    let job = w
        .store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: Some(&session.id),
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Rerun,
                argv: &argv,
                cwd: ".",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let session = w.store.session_of(task.id).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Ended, "the session ended");
    let job = w.store.job(job).unwrap().unwrap();
    assert_eq!(job.state, JobState::Done, "the job is over");
    assert!(
        w.store.open_jobs(Some(task.id)).unwrap().is_empty(),
        "no open jobs"
    );
}

fn branch_exists(main: &Path, branch: &str) -> bool {
    Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(main)
        .output_logged()
        .unwrap()
        .status
        .success()
}

#[test]
fn close_deletes_an_empty_branch_so_the_slug_can_be_spawned_again() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    assert!(branch_exists(&w.main, "sand"), "spawn made the branch");
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!branch_exists(&w.main, "sand"), "the empty branch is gone");
    assert!(
        event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "branch-deleted"),
        "logged"
    );
    let (again, _) = spawn_task(&mut w, "sand", false, false);
    assert_eq!(
        w.store.task(again.id).unwrap().state,
        TaskState::Spawning,
        "the slug spawns again"
    );
    assert!(w.dir.path().join("demo-sand").is_dir(), "a new worktree");
}

#[test]
fn close_keeps_a_branch_with_commits_of_its_own() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    git(&worktree, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!worktree.exists(), "worktree removed");
    assert!(branch_exists(&w.main, "sand"), "the branch with work stays");
    assert!(
        event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "branch-kept"),
        "logged"
    );
}

/// Gives the world's main checkout a bare `origin` that its `master` tracks, and a second clone of it that stands in
/// for the forge: what it pushes reaches `origin` without the main checkout seeing it until it fetches.
fn with_origin(w: &World) -> PathBuf {
    let origin = w.dir.path().join("origin.git");
    git(
        w.dir.path(),
        &["init", "-q", "--bare", "-b", "master", "origin.git"],
    );
    let origin_text = origin.display().to_string().replace('\\', "/");
    git(&w.main, &["remote", "add", "origin", &origin_text]);
    git(&w.main, &["push", "-q", "-u", "origin", "master"]);
    let forge = w.dir.path().join("forge");
    git(w.dir.path(), &["clone", "-q", &origin_text, "forge"]);
    forge
}

/// Merges `branch`, pushed to `origin`, into `origin`'s master from the forge clone, as a pull request merge does.
fn merge_on_forge(forge: &Path, branch: &str) {
    git(forge, &["fetch", "-q", "origin", branch]);
    git(
        forge,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge pull request",
            "FETCH_HEAD",
        ],
    );
    git(forge, &["push", "-q", "origin", "master"]);
}

#[test]
fn close_deletes_a_branch_its_upstream_merged_once_it_has_fetched() {
    let mut w = world();
    let forge = with_origin(&w);
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    git(&worktree, &["commit", "-q", "--allow-empty", "-m", "work"]);
    git(&worktree, &["push", "-q", "origin", "sand"]);
    merge_on_forge(&forge, "sand");
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(
        !branch_exists(&w.main, "sand"),
        "the merged branch is gone though the main checkout was never pulled"
    );
    let kinds = event_kinds(&w.store, &task);
    assert!(kinds.iter().any(|k| k == "branch-deleted"), "{kinds:?}");
    assert!(!kinds.iter().any(|k| k == "branch-kept"), "{kinds:?}");
}

#[test]
fn clean_deletes_a_kept_branch_once_it_landed_and_leaves_one_that_did_not() {
    let mut w = world();
    let forge = with_origin(&w);
    let mut tasks = Vec::new();
    for slug in ["sand", "clay"] {
        let (task, _) = spawn_task(&mut w, slug, false, false);
        let worktree = w.dir.path().join(format!("demo-{slug}"));
        git(&worktree, &["commit", "-q", "--allow-empty", "-m", slug]);
        git(&worktree, &["push", "-q", "origin", slug]);
        let env = env!(w);
        close(&mut w.store, &env, task.id, None).unwrap();
        assert!(branch_exists(&w.main, slug), "{slug}: kept at close");
        tasks.push(task);
    }
    merge_on_forge(&forge, "sand");
    let outcomes = |w: &mut World, dry_run: bool| {
        let env = env!(w);
        let report = clean(&mut w.store, &env, CleanOptions { dry_run, gc: false }).unwrap();
        let project = report.projects.into_iter().next().unwrap();
        assert_eq!(project.fetch_error, None, "the fetch worked");
        project
            .branches
            .into_iter()
            .map(|branch| (branch.branch, branch.outcome))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let unmerged = BranchOutcome::Left {
        reason: "neither the main checkout nor its upstream contains it".to_owned(),
    };
    let planned = outcomes(&mut w, true);
    assert_eq!(
        planned.get("sand"),
        Some(&BranchOutcome::WouldDelete),
        "{planned:?}"
    );
    assert_eq!(planned.get("clay"), Some(&unmerged), "{planned:?}");
    assert!(branch_exists(&w.main, "sand"), "a dry run deletes nothing");
    let done = outcomes(&mut w, false);
    assert_eq!(done.get("sand"), Some(&BranchOutcome::Deleted), "{done:?}");
    assert_eq!(done.get("clay"), Some(&unmerged), "{done:?}");
    assert!(!branch_exists(&w.main, "sand"), "the landed branch is gone");
    assert!(branch_exists(&w.main, "clay"), "the unmerged one stays");
    assert!(
        event_kinds(&w.store, &tasks[0])
            .iter()
            .any(|k| k == "branch-cleaned"),
        "logged on its task"
    );
    let again = outcomes(&mut w, true);
    assert!(
        !again.contains_key("sand"),
        "a deleted branch is not listed again: {again:?}"
    );
}

#[test]
fn a_close_from_outside_waits_for_the_finisher_that_holds_the_claim() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let folder = w.home.root().join("closing");
    std::fs::create_dir_all(&folder).unwrap();
    let claim = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(format!("{}.lock", task.id)))
        .unwrap();
    claim.try_lock().unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        drop(claim);
    });
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    holder.join().unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert_eq!(report.pending, None, "nothing pending: {report:?}");
    assert!(
        !event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "close-claimed"),
        "no claimed close once the other finisher let go"
    );
}

#[test]
fn close_also_deletes_the_empty_branch_a_worker_renamed_to() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    git(&worktree, &["checkout", "-q", "-b", "portal-pistons"]);
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!branch_exists(&w.main, "sand"), "the stored branch is gone");
    assert!(
        !branch_exists(&w.main, "portal-pistons"),
        "the renamed branch is gone"
    );
}

#[test]
fn helper_worktrees_are_made_beside_the_task_and_removed_with_it() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let env = env!(w);
    let made = add_helper(&mut w.store, &env, &task, "sand-part").unwrap();
    let dir = w.dir.path().join("demo-sand-part");
    assert!(dir.is_dir(), "made beside the task's own: {made:?}");
    assert!(!made.existing, "new");
    assert!(
        add_helper(&mut w.store, &env, &task, "sand-part")
            .unwrap()
            .existing,
        "the same again"
    );
    assert!(
        add_helper(&mut w.store, &env, &task, "sand").is_err(),
        "the task's own slug"
    );
    assert!(
        add_helper(&mut w.store, &env, &task, "Not Kebab").is_err(),
        "a bad slug"
    );
    assert_eq!(
        w.store.helper_worktrees(task.id).unwrap().len(),
        1,
        "recorded"
    );
    assert_eq!(
        w.store.worktree_of(task.id).unwrap().unwrap().branch,
        "sand",
        "the task's own worktree is still its own"
    );
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!dir.exists(), "the helper went with the task");
    assert!(
        w.store.helper_worktrees(task.id).unwrap().is_empty(),
        "recorded removed"
    );
    assert!(
        !branch_exists(&w.main, "sand-part"),
        "its empty branch is gone"
    );
}

#[test]
fn a_worktree_the_worker_made_with_a_new_branch_goes_and_leaves_its_branch_at_close() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let dir = w.dir.path().join("demo-by-hand");
    git(
        &w.main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "by-hand",
            dir.to_str().unwrap(),
        ],
    );
    let path = dir.display().to_string().replace('\\', "/");
    w.store
        .record_self_made_worktree(task.id, &path, "by-hand", Actor::Worker)
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!dir.exists(), "removed without the project's command");
    assert!(
        branch_exists(&w.main, "by-hand"),
        "a self-made worktree's branch is never deleted: the line cannot show which add made it"
    );
}

#[test]
fn a_detached_worktree_the_worker_made_leaves_every_branch_alone_at_close() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let dir = w.dir.path().join("demo-probe");
    git(&w.main, &["branch", "bystander"]);
    git(
        &w.main,
        &["worktree", "add", "-q", "--detach", dir.to_str().unwrap()],
    );
    let path = dir.display().to_string().replace('\\', "/");
    w.store
        .record_self_made_worktree(task.id, &path, "", Actor::Worker)
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!dir.exists(), "removed");
    assert!(branch_exists(&w.main, "bystander"), "no branch was deleted");
}

#[test]
fn a_self_made_worktree_with_work_stays_at_close() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let dir = w.dir.path().join("demo-busy");
    git(
        &w.main,
        &["worktree", "add", "-q", "-b", "busy", dir.to_str().unwrap()],
    );
    std::fs::write(dir.join("work.txt"), "unsaved").unwrap();
    let path = dir.display().to_string().replace('\\', "/");
    w.store
        .record_self_made_worktree(task.id, &path, "busy", Actor::Worker)
        .unwrap();
    let env = env!(w);
    close(&mut w.store, &env, task.id, None).unwrap();
    assert!(dir.join("work.txt").exists(), "the work stays");
    assert!(branch_exists(&w.main, "busy"), "its branch stays");
}

#[test]
fn a_helper_worktree_with_work_stays_and_never_holds_up_the_close() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let env = env!(w);
    add_helper(&mut w.store, &env, &task, "sand-part").unwrap();
    let dir = w.dir.path().join("demo-sand-part");
    std::fs::write(dir.join("work.txt"), "unsaved").unwrap();
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(dir.join("work.txt").exists(), "the work stays");
    assert!(
        event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "helper-worktree-refused"),
        "logged"
    );
}

#[cfg(windows)]
mod held_helpers {
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use super::*;
    use headwork::ops::helpers::remove_all;

    const SHARE_READ: u32 = 1;

    /// A working task with a helper headwork made and one the worker made itself.
    fn two_helpers() -> (World, Task, [PathBuf; 2]) {
        two_helpers_in(world())
    }

    fn two_helpers_in(mut w: World) -> (World, Task, [PathBuf; 2]) {
        for name in ["a.txt", "m.txt", "z.txt"] {
            std::fs::write(w.main.join(name), name).unwrap();
        }
        git(&w.main, &["add", "."]);
        git(&w.main, &["commit", "-q", "-m", "files"]);
        let (task, _) = spawn_task(&mut w, "sand", false, false);
        let env = env!(w);
        add_helper(&mut w.store, &env, &task, "sand-part").unwrap();
        let made = w.dir.path().join("demo-sand-part");
        let by_hand = w.dir.path().join("demo-by-hand");
        git(
            &w.main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "by-hand",
                by_hand.to_str().unwrap(),
            ],
        );
        let path = by_hand.display().to_string().replace('\\', "/");
        w.store
            .record_self_made_worktree(task.id, &path, "by-hand", Actor::Worker)
            .unwrap();
        (w, task, [made, by_hand])
    }

    fn hold(dir: &Path) -> File {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(dir.join("m.txt"))
            .unwrap()
    }

    /// Drops the handle shortly after git has forgotten the worktree, so during the retries that follow.
    fn release_after_git(handle: File, admin: PathBuf) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let started = Instant::now();
            while admin.exists() {
                assert!(
                    started.elapsed() < Duration::from_secs(60),
                    "git never forgot the worktree"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(250));
            drop(handle);
        })
    }

    fn helper_states(w: &World, dir: &Path) -> Vec<String> {
        w.store
            .recorded_worktrees()
            .unwrap()
            .into_iter()
            .filter(|(_, row, _)| headwork_adapters::worktree::same_path(Path::new(&row.path), dir))
            .map(|(_, row, _)| row.state)
            .collect()
    }

    #[test]
    fn a_held_file_after_a_failed_remove_script_leaves_the_made_helper_for_the_user() {
        let (mut w, task, [made, by_hand]) = two_helpers_in(world_removing("exit 1"));
        let handle = hold(&made);
        let env = env!(w);
        remove_all(&mut w.store, &env, task.id).unwrap();
        drop(handle);
        let refused = all_events(&w.store, "helper-worktree-refused");
        let error = refused[0]["error"].as_str().unwrap();
        assert!(
            error.starts_with(headwork_core::removal::HALF_REMOVED),
            "{error}"
        );
        assert!(error.ends_with("; remove the rest by hand"), "{error}");
        assert_eq!(helper_states(&w, &made), ["kept"]);
        assert!(!by_hand.exists(), "the self-made one went");
    }

    #[test]
    fn a_held_file_leaves_each_helper_for_the_user_and_the_task_closes() {
        let (mut w, task, helpers) = two_helpers();
        let handles = [hold(&helpers[0]), hold(&helpers[1])];
        let env = env!(w);
        let report = close(&mut w.store, &env, task.id, None).unwrap();
        drop(handles);
        assert_eq!(report.state, TaskState::Closed, "{report:?}");
        let refused = all_events(&w.store, "helper-worktree-refused");
        assert_eq!(refused.len(), 2, "{refused:?}");
        for event in &refused {
            let error = event["error"].as_str().unwrap();
            assert!(
                error.starts_with(headwork_core::removal::HALF_REMOVED),
                "{error}"
            );
            assert!(error.ends_with("; remove the rest by hand"), "{error}");
        }
        for dir in &helpers {
            assert!(dir.join("m.txt").is_file(), "the held file stays");
            assert!(!dir.join("a.txt").exists(), "half removed");
            assert_eq!(helper_states(&w, dir), ["kept"]);
        }
    }

    #[test]
    fn a_file_released_during_the_retries_lets_each_helper_go() {
        let (mut w, task, helpers) = two_helpers();
        let releasers = helpers.each_ref().map(|dir| {
            let admin = w.main.join(".git/worktrees").join(dir.file_name().unwrap());
            assert!(admin.is_dir(), "{}", admin.display());
            release_after_git(hold(dir), admin)
        });
        let env = env!(w);
        let report = close(&mut w.store, &env, task.id, None).unwrap();
        for releaser in releasers {
            releaser.join().unwrap();
        }
        assert_eq!(report.state, TaskState::Closed, "{report:?}");
        assert_eq!(
            all_events(&w.store, "helper-worktree-refused"),
            Vec::<serde_json::Value>::new()
        );
        for dir in &helpers {
            assert!(!dir.exists(), "gone: {}", dir.display());
            assert_eq!(helper_states(&w, dir), ["removed"], "{}", dir.display());
        }
    }
}

#[test]
fn spawn_reuses_a_leftover_empty_branch_but_not_one_with_work() {
    let mut w = world();
    git(&w.main, &["branch", "sand"]);
    git(&w.main, &["commit", "-q", "--allow-empty", "-m", "later"]);
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Spawning,
        "the empty branch is reused"
    );
    let worktree = w.dir.path().join("demo-sand");
    let head = |dir: &Path| {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(dir)
            .output_logged()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        head(&worktree),
        head(&w.main),
        "reset to the main checkout's HEAD"
    );

    git(&w.main, &["branch", "rock"]);
    git(&w.main, &["checkout", "-q", "rock"]);
    git(
        &w.main,
        &["commit", "-q", "--allow-empty", "-m", "rock work"],
    );
    git(&w.main, &["checkout", "-q", "master"]);
    let (rock, _) = spawn_task(&mut w, "rock", false, false);
    assert_eq!(
        w.store.task(rock.id).unwrap().state,
        TaskState::Failed,
        "a branch with work is never reset"
    );
    assert!(!w.dir.path().join("demo-rock").exists(), "no worktree");
    assert!(branch_exists(&w.main, "rock"), "and stays");
}

#[test]
fn closing_one_of_two_panes_keeps_the_workspace() {
    let mut w = world();
    let (first, _) = spawn_task(&mut w, "one", false, false);
    spawn_task(&mut w, "two", false, false);
    let env = env!(w);
    close(&mut w.store, &env, first.id, None).unwrap();
    let calls = w.host.calls();
    assert!(
        calls.last().unwrap().starts_with("close-surface "),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("close-workspace")),
        "{calls:?}"
    );
}

#[test]
fn a_dirty_worktree_keeps_the_task_closing_until_its_failures_are_cleared() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    std::fs::write(worktree.join("work.txt"), "unsaved").unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(
        report.pending.as_deref().unwrap().contains("worktree"),
        "{report:?}"
    );
    assert!(worktree.exists(), "never deleted by force");
    assert!(
        event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "worktree-refused"),
        "logged"
    );
    std::fs::remove_file(worktree.join("work.txt")).unwrap();
    let waiting = reap(&mut w.store, &env).unwrap();
    assert_eq!(
        waiting.first().unwrap().state,
        TaskState::Closing,
        "a lasting refusal waits for the answer: {waiting:?}"
    );
    assert_eq!(
        w.store
            .events(EventFilter {
                task: Some(task.id),
                limit: 200
            })
            .unwrap()
            .iter()
            .filter(|e| e.kind == "worktree-refused")
            .count(),
        1,
        "no second attempt while it waits"
    );
    w.store.clear_removal_attempts(task.id).unwrap();
    let reaped = reap(&mut w.store, &env).unwrap();
    assert_eq!(
        reaped.first().unwrap().state,
        TaskState::Closed,
        "{reaped:?}"
    );
}

#[test]
fn a_transient_removal_failure_backs_off_through_close() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    w.store
        .record_removal_failure(task.id, "error: Permission denied", Actor::User)
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(
        report.pending.as_deref().unwrap().contains("next try in"),
        "{report:?}"
    );
    assert!(worktree.exists(), "no attempt while backing off");
    assert_eq!(
        event_kinds(&w.store, &task)
            .iter()
            .filter(|k| *k == "worktree-refused")
            .count(),
        1,
        "only the seeded refusal"
    );
    w.store.clear_removal_attempts(task.id).unwrap();
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
}

#[test]
fn a_remove_command_that_says_not_a_working_tree_is_not_retried_as_a_refusal() {
    let mut w = world_removing("echo fatal: x is not a working tree >&2; exit 1");
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let worktree = w.dir.path().join("demo-sand");
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(
        worktree.exists(),
        "a folder with files is left for the user"
    );
    let error = w
        .store
        .removal_attempts(task.id)
        .unwrap()
        .last_error
        .unwrap();
    assert!(error.contains("remove it by hand"), "{error}");
}

#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "the braces are the remove command's placeholders"
)]
fn what_a_failed_remove_command_leaves_in_a_forgotten_worktree_is_never_deleted() {
    let mut w = world_removing(
        "rm '{worktree}/.git'; git -C '{main}' worktree prune; echo boom {slug} >&2; exit 1",
    );
    let (task, _) = spawn_task(&mut w, "kept", false, false);
    let worktree = w.dir.path().join("demo-kept");
    std::fs::write(worktree.join("notes.txt"), "mine").unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(worktree.join("notes.txt").exists(), "never deleted");
}

#[test]
fn an_empty_folder_git_no_longer_counts_as_a_worktree_closes() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "stale", false, false);
    let worktree = w.dir.path().join("demo-stale");
    git(
        &w.main,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    std::fs::create_dir(&worktree).unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!worktree.exists(), "the empty folder is deleted");
}

#[test]
fn a_remove_script_that_fails_after_the_worktree_is_gone_closes() {
    let mut w = world();
    let main = w.main.display().to_string().replace('\\', "/");
    let script = format!(
        "git -C '{main}' worktree remove --force '{{worktree}}'; echo no extra worktree has {{slug}} checked out >&2; exit 1"
    );
    w.config = world_removing(&script).config;
    let (task, _) = spawn_task(&mut w, "gone", false, false);
    let worktree = w.dir.path().join("demo-gone");
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!worktree.exists(), "gone");
}

#[test]
fn an_empty_unregistered_folder_closes_even_after_many_transient_failures() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "held", false, false);
    let worktree = w.dir.path().join("demo-held");
    git(
        &w.main,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    std::fs::create_dir(&worktree).unwrap();
    for _ in 0..7 {
        w.store
            .record_removal_failure(task.id, "fatal: Permission denied", Actor::User)
            .unwrap();
    }
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(!worktree.exists(), "the empty folder is deleted");
}

#[test]
fn a_stray_folder_with_files_is_refused_and_kept() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "stray", false, false);
    let worktree = w.dir.path().join("demo-stray");
    git(
        &w.main,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join("notes.txt"), "mine").unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(worktree.join("notes.txt").exists(), "never deleted");
    assert!(
        event_kinds(&w.store, &task)
            .iter()
            .any(|k| k == "worktree-refused"),
        "logged"
    );
}

#[test]
fn closing_a_queued_task_closes_it_at_once_and_the_queue_moves() {
    let mut w = world();
    let (running, _) = spawn_task(&mut w, "one", true, false);
    let (queued, _) = spawn_task(&mut w, "two", true, false);
    assert_eq!(queued.state, TaskState::Queued, "waits");
    let env = env!(w);
    let report = close(&mut w.store, &env, queued.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "queued closes at once");
    let (third, _) = spawn_task(&mut w, "three", true, false);
    assert_eq!(
        third.state,
        TaskState::Queued,
        "the main checkout is still taken"
    );
    let env = env!(w);
    close(&mut w.store, &env, running.id, None).unwrap();
    let pumped = pump(&mut w.store, &env).unwrap();
    assert!(
        matches!(
            pumped.first().map(|p| &p.outcome),
            Some(Outcome::Started { .. })
        ),
        "{pumped:?}"
    );
    assert_eq!(
        w.store.task(third.id).unwrap().state,
        TaskState::Spawning,
        "started"
    );
}

#[test]
fn queue_order_puts_named_tasks_first() {
    let mut w = world();
    spawn_task(&mut w, "one", true, false);
    let (a, _) = spawn_task(&mut w, "a", true, false);
    let (b, _) = spawn_task(&mut w, "b", true, false);
    let (c, _) = spawn_task(&mut w, "c", true, false);
    assert_eq!(
        w.store.queued().unwrap(),
        [a.id, b.id, c.id],
        "oldest first"
    );
    w.store.set_queue_order(&[c.id, b.id], Actor::User).unwrap();
    assert_eq!(
        w.store.queued().unwrap(),
        [c.id, b.id, a.id],
        "ranked first"
    );
    w.store
        .transition(a.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    assert!(
        w.store.set_queue_order(&[a.id], Actor::User).is_err(),
        "only queued tasks can be ordered"
    );
}

fn sleeper() -> std::process::Child {
    if cfg!(windows) {
        Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .spawn()
            .unwrap()
    } else {
        Command::new("sleep").arg("30").spawn().unwrap()
    }
}

#[test]
fn a_self_close_of_a_session_from_before_hot_reload_starts_a_backup_finisher() {
    let mut w = world();
    let mut launchers = Vec::new();
    for (slug, recorded) in [("old", false), ("new", true)] {
        let (task, _) = spawn_task(&mut w, slug, false, false);
        let session = w.store.session_of(task.id).unwrap().unwrap();
        let (launcher, claude) = (sleeper(), sleeper());
        w.store
            .session_launched(&session.id, launcher.id(), claude.id(), "job")
            .unwrap();
        if recorded {
            w.store
                .append_event(
                    Actor::Worker,
                    Some(task.id),
                    Some(&session.id),
                    "build",
                    &serde_json::json!({ "stamp": "1:1" }),
                )
                .unwrap();
        }
        let env = env!(w);
        let report = close(&mut w.store, &env, task.id, Some(&session.id)).unwrap();
        assert_eq!(
            report.state,
            TaskState::Closing,
            "the launcher finishes: {report:?}"
        );
        assert!(
            report.left_to_launcher(),
            "a self-close is left to the launcher, so its caller runs no queue: {report:?}"
        );
        let calls = w.host.calls();
        assert!(
            !calls.iter().any(|c| c.ends_with(" Escape")),
            "{slug}: a self-close never interrupts its own turn: {calls:?}"
        );
        let backup = event_kinds(&w.store, &task)
            .iter()
            .any(|kind| kind == "backup-finisher");
        assert_eq!(
            backup, !recorded,
            "{slug}: a backup finisher only without a build record"
        );
        launchers.push(launcher);
    }
    for mut launcher in launchers {
        launcher.kill().unwrap_or(());
        launcher.wait().unwrap();
    }
}

fn short_lived(seconds: u32) -> std::process::Child {
    if cfg!(windows) {
        Command::new("ping")
            .args(["-n", &(seconds + 1).to_string(), "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    } else {
        Command::new("sleep")
            .arg(seconds.to_string())
            .spawn()
            .unwrap()
    }
}

#[test]
fn close_types_exit_and_kills_only_a_claude_that_stays() {
    for (slug, stays) in [("stays", true), ("leaves", false)] {
        let mut w = world_graced("builtin", "", if stays { 2 } else { 20 });
        let (task, _) = spawn_task(&mut w, slug, false, false);
        let session = w.store.session_of(task.id).unwrap().unwrap();
        let surface = session.host_surface.clone().unwrap();
        let mut launcher = short_lived(1);
        let mut claude = if stays { sleeper() } else { short_lived(1) };
        w.store
            .session_launched(&session.id, launcher.id(), claude.id(), "job")
            .unwrap();
        let env = env!(w);
        close(&mut w.store, &env, task.id, None).unwrap();
        let calls = w.host.calls();
        assert!(
            calls.contains(&format!("send {surface} /exit")),
            "{slug}: /exit typed into the pane: {calls:?}"
        );
        assert!(
            calls.contains(&format!("send-key {surface} Enter")),
            "{slug}: and sent: {calls:?}"
        );
        let at = |call: String| calls.iter().position(|c| *c == call);
        let order = [
            at(format!("send-key {surface} Escape")),
            at(format!("send-key {surface} Ctrl('u')")),
            at(format!("send {surface} /exit")),
            at(format!("send-key {surface} Enter")),
        ];
        assert!(
            order.iter().all(Option::is_some) && order.is_sorted(),
            "{slug}: Escape and a cleared line come before /exit and Enter: {calls:?}"
        );
        let kinds = event_kinds(&w.store, &task);
        let asked = kinds.iter().filter(|k| *k == "exit-asked").count();
        assert_eq!(
            asked,
            if stays { 3 } else { 1 },
            "{slug}: a claude that stays climbs all three steps: {kinds:?}"
        );
        assert_eq!(
            kinds.iter().any(|k| k == "exit-ignored"),
            stays,
            "{slug}: only a claude that stays is ended by force: {kinds:?}"
        );
        assert!(claude.wait().is_ok(), "{slug}: claude is gone");
        launcher.kill().unwrap_or(());
        launcher.wait().unwrap();
    }
}

#[test]
fn close_types_nothing_into_a_pane_whose_claude_is_already_gone() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "gone", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let mut launcher = short_lived(4);
    let claude = common::reap(short_lived(1));
    w.store
        .session_launched(&session.id, launcher.id(), claude, "job")
        .unwrap();
    let env = env!(w);
    close(&mut w.store, &env, task.id, None).unwrap();
    let calls = w.host.calls();
    assert!(
        !calls.iter().any(|c| c.ends_with(" /exit")),
        "no /exit for a dead claude: {calls:?}"
    );
    launcher.kill().unwrap_or(());
    launcher.wait().unwrap();
}

fn stale_job(w: &mut World, task: &Task, pid: u32, policy: ParkPolicy) -> i64 {
    let argv = vec!["bash".to_owned(), "scripts/rl-run.sh".to_owned()];
    let identity =
        headwork_adapters::proc::identify(pid).map(|now| headwork_core::process::ProcessIdentity {
            started: now.started - 3600,
            ..now
        });
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "demo",
                label: "sac32",
                park_policy: policy,
                argv: &argv,
                cwd: ".",
                pid: Some(pid),
                identity: identity.as_ref(),
                checkpoint_path: Some("out/checkpoint.json"),
                gate: Some(headwork_core::gate::GateClass::Cpu),
                restart: true,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap()
}

fn assert_left_alone(w: &World, job: i64, other: &mut std::process::Child) {
    let row = w.store.job(job).unwrap().unwrap();
    assert_eq!(row.state, JobState::Done, "over, not parked: {row:?}");
    assert!(
        row.note
            .as_deref()
            .is_some_and(|note| note.contains("another program")),
        "{row:?}"
    );
    assert!(
        headwork_adapters::proc::is_alive(other.id()).unwrap(),
        "the program that took the pid still runs"
    );
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_job_whose_pid_another_program_took_is_never_stopped() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let mut other = sleeper();
    let job = stale_job(&mut w, &task, other.id(), ParkPolicy::Checkpoint);
    let row = w.store.job(job).unwrap().unwrap();
    assert!(
        !headwork::ops::jobs::has_running_job(&w.store, task.id).unwrap(),
        "does not count as running"
    );
    headwork::ops::jobs::stop(
        &mut w.store,
        &row,
        ParkCause::Stopped,
        "stopped by its session",
        Actor::Worker,
    )
    .unwrap();
    assert_left_alone(&w, job, &mut other);
}

#[test]
fn refreshing_the_jobs_marks_a_taken_over_pid_over() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let mut other = sleeper();
    let job = stale_job(&mut w, &task, other.id(), ParkPolicy::Checkpoint);
    let open = headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    assert!(open.iter().all(|row| row.id != job), "not listed");
    assert_left_alone(&w, job, &mut other);
}

#[test]
fn closing_a_task_leaves_a_program_that_took_its_job_pid() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let mut other = sleeper();
    let job = stale_job(&mut w, &task, other.id(), ParkPolicy::Rerun);
    let env = env!(w);
    close(&mut w.store, &env, task.id, None).unwrap();
    assert_left_alone(&w, job, &mut other);
}

#[test]
fn a_job_from_before_identities_under_an_unrelated_program_is_left_alone() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let mut other = sleeper();
    let argv = vec!["bash".to_owned(), "scripts/rl-run.sh".to_owned()];
    let job = w
        .store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "demo",
                label: "sac32",
                park_policy: ParkPolicy::Checkpoint,
                argv: &argv,
                cwd: ".",
                pid: Some(other.id()),
                identity: None,
                checkpoint_path: Some("out/checkpoint.json"),
                gate: Some(headwork_core::gate::GateClass::Cpu),
                restart: true,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    let row = w.store.job(job).unwrap().unwrap();
    headwork::ops::jobs::stop(
        &mut w.store,
        &row,
        ParkCause::Park,
        "stopped for the park",
        Actor::User,
    )
    .unwrap();
    assert_left_alone(&w, job, &mut other);
}

#[test]
fn forgetting_a_job_touches_no_process() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let mut other = sleeper();
    let argv = vec!["ping".to_owned()];
    let identity = headwork_adapters::proc::identify(other.id());
    let job = w
        .store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "demo",
                label: "pinger",
                park_policy: ParkPolicy::Rerun,
                argv: &argv,
                cwd: ".",
                pid: Some(other.id()),
                identity: identity.as_ref(),
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: "ping.log",
            },
            Actor::Worker,
        )
        .unwrap();
    assert!(
        headwork::ops::jobs::forget(&mut w.store, job, "  ", Actor::User).is_err(),
        "a reason is required"
    );
    let row =
        headwork::ops::jobs::forget(&mut w.store, job, "stopped and forked", Actor::User).unwrap();
    assert_eq!(
        (row.state, row.note.as_deref()),
        (JobState::Done, Some("forgotten: stopped and forked")),
        "over"
    );
    assert!(
        headwork::ops::jobs::forget(&mut w.store, job, "again", Actor::User).is_err(),
        "already over"
    );
    assert!(
        headwork::ops::jobs::forget(&mut w.store, 9999, "none", Actor::User).is_err(),
        "unknown"
    );
    assert!(
        headwork_adapters::proc::is_alive(other.id()).unwrap(),
        "the process still runs"
    );
    other.kill().unwrap();
    other.wait().unwrap();
}

fn merged_pr(state: headwork_adapters::git::PrState) -> headwork_adapters::git::PrInfo {
    headwork_adapters::git::PrInfo {
        repo: "acme/demo".to_owned(),
        number: 7,
        url: "https://github.com/acme/demo/pull/7".to_owned(),
        state,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    }
}

#[test]
fn force_finishes_a_stuck_close_by_keeping_the_refused_worktree() {
    use headwork::ops::close::close_forced;
    use headwork_adapters::git::{FakeGit, PrState};
    let mut w = world_removing("echo not merged into master >&2; exit 1");
    let (task, _) = spawn_task(&mut w, "worked", false, false);
    let dir = w.dir.path().join("demo-worked");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let env = env!(w);
    let git_host = FakeGit::new();
    let refused = close_forced(&mut w.store, &env, &git_host, task.id, None).unwrap_err();
    assert!(
        refused.to_string().contains("stuck in closing"),
        "{refused}"
    );
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "stuck: {report:?}");
    let none = close_forced(&mut w.store, &env, &git_host, task.id, None).unwrap_err();
    assert!(none.to_string().contains("has none"), "{none}");
    git_host.set("worked", merged_pr(PrState::Open));
    let open = close_forced(&mut w.store, &env, &git_host, task.id, None).unwrap_err();
    assert!(open.to_string().contains("is open"), "{open}");
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Closing,
        "unchanged"
    );
    git_host.set("worked", merged_pr(PrState::Merged));
    let report = close_forced(&mut w.store, &env, &git_host, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert!(dir.exists(), "the worktree stays on disk");
    let row = w.store.worktree_of(task.id).unwrap().unwrap();
    assert_eq!(row.state, "kept", "recorded kept");
    let kinds = event_kinds(&w.store, &task);
    for kind in ["force-finish", "worktree-kept"] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} in {kinds:?}");
    }
}

#[test]
fn force_is_refused_while_a_job_runs_or_for_a_worker() {
    use headwork::ops::close::close_forced;
    use headwork_adapters::git::{FakeGit, PrState};
    let mut w = world_removing("echo not merged into master >&2; exit 1");
    let (task, _) = spawn_task(&mut w, "worked", false, false);
    let dir = w.dir.path().join("demo-worked");
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let env = env!(w);
    close(&mut w.store, &env, task.id, None).unwrap();
    let argv = vec!["train".to_owned()];
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "demo",
                label: "training",
                park_policy: ParkPolicy::Rerun,
                argv: &argv,
                cwd: ".",
                pid: None,
                identity: None,
                checkpoint_path: None,
                gate: None,
                restart: true,
                log_path: "train.log",
            },
            Actor::Worker,
        )
        .unwrap();
    let git_host = FakeGit::new();
    git_host.set("worked", merged_pr(PrState::Merged));
    let job = close_forced(&mut w.store, &env, &git_host, task.id, None).unwrap_err();
    assert!(job.to_string().contains("no live job"), "{job}");
    let worker = Env {
        actor: Actor::Worker,
        ..env!(w)
    };
    let refused = close_forced(&mut w.store, &worker, &git_host, task.id, None).unwrap_err();
    assert!(refused.to_string().contains("worker"), "{refused}");
    let named = close_forced(&mut w.store, &worker, &git_host, task.id, Some("sess-1"))
        .unwrap_err()
        .to_string();
    assert!(
        named.contains("sess-1")
            && named.contains("HEADWORK_SESSION")
            && named.contains("plain terminal"),
        "{named}"
    );
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Closing,
        "unchanged"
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
fn close_leaves_programs_that_took_a_sessions_pids_over_alone() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "reused", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    record_reused(&mut w.store, &session.id, launcher.id(), claude.id());
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(
        report.state,
        TaskState::Closed,
        "the pids count as gone: {report:?}"
    );
    let calls = w.host.calls();
    assert!(
        !calls.iter().any(|c| c.ends_with(" /exit")),
        "no /exit for a claude whose pid another program holds: {calls:?}"
    );
    for child in [&mut launcher, &mut claude] {
        assert!(child.try_wait().unwrap().is_none(), "left running");
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let reused = event_kinds(&w.store, &task)
        .iter()
        .filter(|kind| *kind == "pid-reused")
        .count();
    assert_eq!(reused, 2, "both pids are logged");
}

#[test]
fn close_logs_the_tasks_token_total() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap().id;
    let folder = w.dir.path().join(".claude/projects/S--demo");
    std::fs::create_dir_all(&folder).unwrap();
    let transcript = folder.join(format!("{session}.jsonl"));
    let line = serde_json::json!({
        "type": "assistant",
        "timestamp": "2026-11-22T10:00:00.000Z",
        "message": { "id": "m1", "model": "claude-haiku-5-5", "usage": { "input_tokens": 40, "output_tokens": 2 } }
    });
    std::fs::write(&transcript, format!("{line}\n")).unwrap();
    headwork::ops::usage::read_transcript(&mut w.store, &transcript).unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    assert_eq!(
        report.usage.map(|usage| usage.tokens.total()),
        Some(42),
        "in the report"
    );
    let events = w
        .store
        .events(EventFilter {
            task: Some(task.id),
            limit: 100,
        })
        .unwrap();
    let total = events
        .iter()
        .find(|event| event.kind == "usage-total")
        .unwrap();
    assert_eq!(total.data["total"], 42, "{:?}", total.data);
    assert_eq!(total.data["input"], 40, "{:?}", total.data);
}

fn exit_target<'a>(surface: &str, gone: impl Fn() -> bool + 'a) -> ExitTarget<'a> {
    ExitTarget {
        task: None,
        session: format!("session-{surface}"),
        surface: SurfaceId(surface.to_owned()),
        gone: Box::new(gone),
    }
}

fn typed_into(host: &FakeHost, surface: &str) -> Vec<String> {
    host.calls()
        .into_iter()
        .filter_map(|call| {
            call.strip_prefix(&format!("send-key {surface} "))
                .or_else(|| call.strip_prefix(&format!("send {surface} ")))
                .map(str::to_owned)
        })
        .collect()
}

fn all_events(store: &Store, kind: &str) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: None,
            limit: 500,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

const OUTSIDE_STEP: [&str; 4] = ["Escape", "Ctrl('u')", "/exit", "Enter"];
const CTRL_C: [&str; 2] = ["Ctrl('c')", "Ctrl('c')"];

fn own_ladder() -> Vec<&'static str> {
    ["/exit", "Enter"]
        .iter()
        .chain(OUTSIDE_STEP.iter())
        .chain(CTRL_C.iter())
        .copied()
        .collect()
}

#[test]
fn the_exit_ladder_types_each_modes_steps_and_ends_on_ctrl_c_twice() {
    let w = world();
    let env = env!(w);
    let host = &w.host;
    let stays = exit_target("surf-outside", || false);
    let outcome = ask(&w.store, &env, ExitMode::Outside, &[stays]).unwrap();
    assert_eq!(outcome, [Asked::Stayed], "it never leaves");
    let expected: Vec<&str> = OUTSIDE_STEP
        .iter()
        .chain(OUTSIDE_STEP.iter())
        .chain(CTRL_C.iter())
        .copied()
        .collect();
    assert_eq!(typed_into(host, "surf-outside"), expected, "outside");

    let ctrl_c_twice = || {
        host.calls()
            .iter()
            .filter(|call| *call == "send-key surf-own Ctrl('c')")
            .count()
            >= 2
    };
    let own = exit_target("surf-own", ctrl_c_twice);
    let outcome = ask(&w.store, &env, ExitMode::Own, &[own]).unwrap();
    assert_eq!(outcome, [Asked::Left], "it leaves on the second Ctrl+C");
    assert_eq!(
        typed_into(host, "surf-own"),
        own_ladder(),
        "own: a plain /exit first, never Escape before it"
    );
    let own_steps: Vec<String> = all_events(&w.store, "exit-asked")
        .iter()
        .filter(|data| data["mode"] == "own")
        .map(|data| data["step"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        own_steps,
        ["exit", "clear-and-exit", "ctrl-c"],
        "logged steps"
    );
    assert_eq!(
        all_events(&w.store, "exit-ignored").len(),
        5,
        "three outside steps and two own steps went unheeded"
    );
}

#[test]
fn the_exit_ladder_asks_several_sessions_in_one_pass_and_stops_for_those_that_left() {
    let w = world();
    let env = env!(w);
    let host = &w.host;
    let quick = exit_target("surf-quick", || {
        host.calls().contains(&"send surf-quick /exit".to_owned())
    });
    let slow = exit_target("surf-slow", || false);
    let gone = exit_target("surf-gone", || true);
    let start = std::time::Instant::now();
    let outcome = ask(&w.store, &env, ExitMode::Outside, &[quick, slow, gone]).unwrap();
    let took = start.elapsed();
    assert_eq!(
        outcome,
        [Asked::Left, Asked::Stayed, Asked::Left],
        "outcomes"
    );
    assert_eq!(
        typed_into(host, "surf-quick"),
        OUTSIDE_STEP,
        "one step for the session that left"
    );
    assert!(
        !host
            .calls()
            .iter()
            .any(|call| call.starts_with("read-screen surf-quick ")),
        "a session that leaves within the first second costs no screen read"
    );
    assert!(
        typed_into(host, "surf-gone").is_empty(),
        "nothing for one already gone"
    );
    assert_eq!(typed_into(host, "surf-slow").len(), 10, "every step");
    let calls = host.calls();
    let at = |call: &str| calls.iter().position(|c| c == call).unwrap();
    assert!(
        at("send-key surf-slow Escape") < at("send surf-quick /exit"),
        "each input goes into every pane before the next: {calls:?}"
    );
    assert!(
        took < Duration::from_secs(12),
        "one ladder of three 2 s graces, not one per session: {took:?}"
    );
}

const EXIT_DIALOG: &str = "▔▔▔▔  Background work is running\n  The following will stop when you exit:\n  \
                           shell · Sleep 600 seconds in background\n  ❯ 1. Exit and stop tasks\n    3. Stay\n  \
                           enter to confirm · esc to cancel";

fn enters(host: &FakeHost, surface: &str) -> usize {
    let enter = format!("send-key {surface} Enter");
    host.calls().iter().filter(|call| **call == enter).count()
}

#[test]
fn the_exit_ladder_answers_the_background_work_dialog_and_leaves_other_screens_alone() {
    for mode in [ExitMode::Own, ExitMode::Outside] {
        let w = world_graced("builtin", "", 3);
        let env = env!(w);
        let host = &w.host;
        for surface in ["surf-dialog", "surf-stuck"] {
            host.set_screen(&SurfaceId(surface.to_owned()), EXIT_DIALOG);
        }
        host.set_screen(
            &SurfaceId("surf-busy".to_owned()),
            "working\n\nesc to interrupt",
        );
        host.fail_screen(&SurfaceId("surf-blind".to_owned()));
        let targets = [
            exit_target("surf-dialog", || enters(host, "surf-dialog") >= 2),
            exit_target("surf-stuck", || false),
            exit_target("surf-busy", || false),
            exit_target("surf-blind", || false),
        ];
        let outcome = ask(&w.store, &env, mode, &targets).unwrap();
        assert_eq!(
            outcome,
            [Asked::Left, Asked::Stayed, Asked::Stayed, Asked::Stayed],
            "{mode:?}"
        );
        let first: &[&str] = match mode {
            ExitMode::Own => &["/exit", "Enter"],
            ExitMode::Outside => &OUTSIDE_STEP,
        };
        let mut confirmed = first.to_vec();
        confirmed.push("Enter");
        assert_eq!(
            typed_into(host, "surf-dialog"),
            confirmed,
            "one Enter, no second step ({mode:?})"
        );
        let plain = typed_into(host, "surf-busy");
        assert_eq!(
            typed_into(host, "surf-blind"),
            plain,
            "an unreadable screen gets today's keys"
        );
        assert_eq!(
            plain.last().map(String::as_str),
            Some("Ctrl('c')"),
            "{mode:?}"
        );
        assert_eq!(
            enters(host, "surf-busy"),
            2,
            "only the ladder's own Enter ({mode:?})"
        );
        assert_eq!(
            enters(host, "surf-stuck"),
            2 + 3,
            "one more Enter a step ({mode:?})"
        );

        let confirmations = all_events(&w.store, "exit-confirmed");
        assert_eq!(
            confirmations.len(),
            4,
            "one for the dialog that answered, three for the stuck one"
        );
        let asked = &all_events(&w.store, "exit-asked")[0];
        assert!(
            confirmations.iter().any(|data| data == asked),
            "the fields of exit-asked: {confirmations:?}"
        );
        let screens: Vec<Option<String>> = all_events(&w.store, "exit-ignored")
            .iter()
            .map(|data| data["screen"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            screens.len(),
            9,
            "three steps of three sessions that stayed"
        );
        assert_eq!(
            screens.iter().filter(|screen| screen.is_none()).count(),
            3,
            "none for the unreadable pane"
        );
        assert!(
            screens
                .iter()
                .flatten()
                .any(|screen| screen == "working\nesc to interrupt"),
            "{screens:?}"
        );
    }
}

#[test]
fn a_session_that_left_while_its_pane_was_read_gets_no_enter() {
    let w = world_graced("builtin", "", 3);
    let env = env!(w);
    let host = &w.host;
    let surface = SurfaceId("surf-late".to_owned());
    host.set_screen(&surface, EXIT_DIALOG);
    let left = std::rc::Rc::new(std::cell::Cell::new(false));
    let leaves = std::rc::Rc::clone(&left);
    host.during_next_read(move || leaves.set(true));
    let outcome = ask(
        &w.store,
        &env,
        ExitMode::Own,
        &[exit_target("surf-late", || left.get())],
    )
    .unwrap();
    assert_eq!(outcome, [Asked::Left], "it left during the read");
    assert_eq!(
        typed_into(host, "surf-late"),
        ["/exit", "Enter"],
        "no key after it left"
    );
}

#[test]
fn a_grace_of_zero_asks_nothing() {
    let mut w = world();
    w.config.watch.exit_grace_s = 0;
    let env = env!(w);
    let outcome = ask(
        &w.store,
        &env,
        ExitMode::Own,
        &[exit_target("surf-off", || false)],
    )
    .unwrap();
    assert_eq!(outcome, [Asked::Stayed], "left for the caller to end");
    assert!(w.host.calls().is_empty(), "{:?}", w.host.calls());
}

/// A program that starts and fails at once: the test binary itself, which takes `self-exit` for a test filter and
/// refuses the flags after it.
fn harmless_exe() -> PathBuf {
    std::env::current_exe().unwrap()
}

#[test]
fn a_self_close_from_the_cli_hands_the_exit_to_a_detached_closer() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "self", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let surface = session.host_surface.clone().unwrap();
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    w.store
        .session_launched(&session.id, launcher.id(), claude.id(), "job")
        .unwrap();
    let exe = harmless_exe();
    let env = Env {
        exe: &exe,
        ..env!(w)
    };
    let report = close(&mut w.store, &env, task.id, Some(&session.id)).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert_eq!(report.pending.as_deref(), Some(CLOSER_ASKS), "{report:?}");
    assert!(report.left_to_launcher(), "its caller runs no queue");
    assert!(
        typed_into(&w.host, &surface).is_empty(),
        "the command types nothing while its own tool call runs: {:?}",
        w.host.calls()
    );
    let closer = all_events(&w.store, "closer");
    assert_eq!(closer.len(), 1, "{closer:?}");
    let argv: Vec<&str> = closer[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let id = task.id.to_string();
    let after = std::process::id().to_string();
    assert_eq!(
        argv.get(..7).unwrap(),
        [
            "self-exit",
            "--task",
            id.as_str(),
            "--session",
            session.id.as_str(),
            "--after",
            after.as_str()
        ],
        "the closer waits for this process: {argv:?}"
    );
    assert!(closer[0]["closer"].is_u64(), "it started: {closer:?}");
    assert!(
        claude.try_wait().unwrap().is_none(),
        "claude is left for the closer to ask"
    );
    for child in [&mut launcher, &mut claude] {
        child.kill().unwrap_or(());
        child.wait().unwrap();
    }
}

fn dead_pid() -> u32 {
    common::reap(short_lived(0))
}

#[test]
fn the_detached_closer_climbs_the_own_ladder_and_ends_claude_only_after_it() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "stay", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let surface = session.host_surface.clone().unwrap();
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    w.store
        .session_launched(&session.id, launcher.id(), claude.id(), "job")
        .unwrap();
    let env = env!(w);
    let early = self_exit_after(&mut w.store, &env, task.id, &session.id, dead_pid()).unwrap();
    assert_eq!(early, SelfExit::NotClosing, "a working task is not asked");
    assert!(typed_into(&w.host, &surface).is_empty(), "nothing typed");
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    let end = self_exit_after(&mut w.store, &env, task.id, &session.id, dead_pid()).unwrap();
    assert_eq!(end, SelfExit::Ended, "the sleeper ignores every step");
    assert_eq!(
        typed_into(&w.host, &surface),
        own_ladder(),
        "the own ladder"
    );
    let kinds = event_kinds(&w.store, &task);
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "exit-ignored").count(),
        3,
        "every step was waited out before the kill: {kinds:?}"
    );
    assert!(claude.wait().is_ok(), "claude is ended after the ladder");
    launcher.kill().unwrap_or(());
    launcher.wait().unwrap();
}

#[test]
fn a_closer_that_does_not_start_ends_claude_at_once_and_leaves_the_close_to_the_launcher() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "nocloser", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let surface = session.host_surface.clone().unwrap();
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    w.store
        .session_launched(&session.id, launcher.id(), claude.id(), "job")
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, Some(&session.id)).unwrap();
    assert_eq!(
        report.pending.as_deref(),
        Some(headwork::ops::close::LAUNCHER_FINISHES),
        "{EXE} does not exist, so no closer asks: {report:?}"
    );
    assert!(report.left_to_launcher(), "its caller still runs no queue");
    let closer = all_events(&w.store, "closer");
    assert_eq!(closer.len(), 1, "{closer:?}");
    assert!(
        closer[0]["error"].is_string() && closer[0]["closer"].is_null(),
        "the failed start is logged: {closer:?}"
    );
    assert!(
        typed_into(&w.host, &surface).is_empty(),
        "nothing typed into its own pane: {:?}",
        w.host.calls()
    );
    assert!(claude.wait().is_ok(), "claude is ended at once, as before");
    launcher.kill().unwrap_or(());
    launcher.wait().unwrap();
}

fn interrupt(w: &mut World, task: &Task) {
    use headwork_core::lifecycle::SessionFacts;
    use headwork_core::{MachineMode, Trigger};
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
        .transition(
            task.id,
            &Trigger::ProcessLost {
                machine: MachineMode::Normal,
            },
            Actor::Hook,
        )
        .unwrap();
}

#[test]
fn closing_an_interrupted_task_records_the_merged_pull_request_of_its_branch() {
    use headwork::ops::close::close_with_git;
    use headwork_adapters::git::{FakeGit, PrState};
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "worked", false, false);
    interrupt(&mut w, &task);
    let git_host = FakeGit::new();
    git_host.set("worked", merged_pr(PrState::Merged));
    let env = env!(w);
    close_with_git(&mut w.store, &env, &git_host, task.id, None).unwrap();
    let recorded = w.store.recorded_prs(task.id).unwrap();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].state, "merged", "recorded as merged");
}

#[test]
fn a_host_that_cannot_answer_is_logged_and_the_close_of_an_interrupted_task_goes_on() {
    use headwork::ops::close::close_with_git;
    use headwork_adapters::git::FakeGit;
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "worked", false, false);
    interrupt(&mut w, &task);
    let git_host = FakeGit::new();
    git_host.set_lookups_down(true);
    let env = env!(w);
    close_with_git(&mut w.store, &env, &git_host, task.id, None).unwrap();
    let kinds = event_kinds(&w.store, &task);
    assert!(kinds.iter().any(|k| k == "pr-lookup-failed"), "{kinds:?}");
    assert_eq!(
        w.store.task(task.id).unwrap().state,
        TaskState::Closed,
        "closed anyway"
    );
}

#[test]
fn closing_a_working_task_does_not_look_up_its_pull_requests_first() {
    use headwork::ops::close::close_with_git;
    use headwork_adapters::git::FakeGit;
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "worked", false, false);
    let git_host = FakeGit::new();
    git_host.set_lookups_down(true);
    let env = env!(w);
    close_with_git(&mut w.store, &env, &git_host, task.id, None).unwrap();
    let kinds = event_kinds(&w.store, &task);
    assert!(!kinds.iter().any(|k| k == "pr-lookup-failed"), "{kinds:?}");
}

#[test]
fn a_second_launcher_for_a_task_with_a_running_session_is_refused_and_logged() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "twice", false, false);
    let session = w.store.session_of(task.id).unwrap().unwrap();
    let (mut launcher, mut claude) = (sleeper(), sleeper());
    let identity = |pid: u32| headwork_adapters::proc::identify(pid);
    let (launcher_identity, claude_identity) = (identity(launcher.id()), identity(claude.id()));
    w.store
        .session_launched_identified(
            &session.id,
            headwork_store::Launched {
                pid: launcher.id(),
                identity: launcher_identity.as_ref(),
            },
            headwork_store::Launched {
                pid: claude.id(),
                identity: claude_identity.as_ref(),
            },
            "job",
        )
        .unwrap();
    let error = headwork::ops::launch::launch(
        &w.home,
        task.id,
        &session.id,
        headwork::ops::launch::StartMode::Fresh { crash: true },
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("already has a running session"),
        "{error:#}"
    );
    assert!(
        event_kinds(&w.store, &task).contains(&"duplicate-launch-refused".to_owned()),
        "logged"
    );
    for child in [&mut launcher, &mut claude] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

fn gone_pid() -> u32 {
    common::reap(short_lived(1))
}

fn plain_job(
    w: &mut World,
    task: &Task,
    policy: ParkPolicy,
    restart: bool,
    argv: &[String],
) -> i64 {
    let log = w.dir.path().join("lost-job.log");
    w.store
        .register_job(
            &NewJob {
                task_id: Some(task.id),
                session_id: None,
                project: "demo",
                label: "sac64-resume-in-4h",
                park_policy: policy,
                argv,
                cwd: w.dir.path().to_str().unwrap(),
                pid: Some(gone_pid()),
                identity: None,
                checkpoint_path: Some("out/checkpoint.json"),
                gate: None,
                restart,
                log_path: log.to_str().unwrap(),
            },
            Actor::Worker,
        )
        .unwrap()
}

fn machine_loss(w: &World) {
    w.store
        .append_event(
            Actor::Tick,
            None,
            None,
            "machine-loss",
            &serde_json::json!({}),
        )
        .unwrap();
}

fn exit_now() -> Vec<String> {
    vec!["bash".to_owned(), "-c".to_owned(), "exit 0".to_owned()]
}

#[test]
fn a_job_that_ended_with_no_machine_loss_is_done() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let job = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    let row = w.store.job(job).unwrap().unwrap();
    assert_eq!(row.state, JobState::Done, "{row:?}");
    assert!(!row.is_lost(), "{row:?}");
}

#[test]
fn a_job_a_machine_loss_killed_is_parked_as_lost_when_it_may_restart_and_failed_when_it_may_not() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let rerun = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    let checkpoint = plain_job(&mut w, &task, ParkPolicy::Checkpoint, true, &exit_now());
    let finish = plain_job(&mut w, &task, ParkPolicy::Finish, true, &exit_now());
    let once = plain_job(&mut w, &task, ParkPolicy::Rerun, false, &exit_now());
    machine_loss(&w);
    let open = headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    assert!(open.is_empty(), "none still runs: {open:?}");
    for id in [rerun, checkpoint] {
        let row = w.store.job(id).unwrap().unwrap();
        assert!(row.is_lost(), "{row:?}");
    }
    for id in [finish, once] {
        let row = w.store.job(id).unwrap().unwrap();
        assert_eq!(row.state, JobState::Failed, "{row:?}");
        assert!(
            row.note
                .as_deref()
                .is_some_and(|n| n.starts_with(headwork_store::LOST_NOTE_PREFIX)),
            "{row:?}"
        );
    }
}

#[test]
fn a_job_started_after_the_machine_loss_is_not_lost_with_it() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    machine_loss(&w);
    let job = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    assert_eq!(w.store.job(job).unwrap().unwrap().state, JobState::Done);
}

#[test]
fn a_lost_job_starts_again_but_one_a_park_stopped_does_not() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let lost = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    let stopped = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    w.store
        .set_job_state(
            stopped,
            JobMove::Parked(ParkCause::Park),
            Some("stopped for the park"),
            Actor::Tick,
        )
        .unwrap();
    let held = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    w.store
        .set_job_state(
            held,
            JobMove::Parked(ParkCause::Stopped),
            Some("stopped by its session"),
            Actor::Worker,
        )
        .unwrap();
    machine_loss(&w);
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    assert_eq!(
        w.store.job(stopped).unwrap().unwrap().state,
        JobState::Parked,
        "park-stopped waits"
    );
    let shell = headwork_adapters::shell::default_shell();
    let started = headwork::ops::jobs::restart_lost(
        &mut w.store,
        &shell,
        Path::new("no-headwork"),
        Actor::Tick,
    )
    .unwrap();
    let ids: Vec<i64> = started.iter().map(|(job, _)| job.id).collect();
    assert_eq!(ids, [lost], "only the lost one: {started:?}");
    let row = w.store.job(lost).unwrap().unwrap();
    assert_eq!(row.state, JobState::Running, "{row:?}");
    assert!(row.pid.is_some_and(|pid| pid != 0), "{row:?}");
    assert!(!row.is_lost(), "running again: {row:?}");
    assert!(
        started
            .iter()
            .all(|(_, outcome)| outcome.starts_with("started again")),
        "{started:?}"
    );
    assert!(
        w.store.job(stopped).unwrap().unwrap().state == JobState::Parked,
        "left for resume"
    );
    assert_eq!(
        w.store.job(held).unwrap().unwrap().park_cause,
        Some(ParkCause::Stopped),
        "a job stopped on purpose is never started by the tick"
    );
}

fn loss_event(w: &World, kind: &str) {
    w.store
        .append_event(Actor::Tick, None, None, kind, &serde_json::json!({}))
        .unwrap();
}

#[test]
fn a_machine_loss_event_counts_and_a_later_start_ends_its_reach() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let job = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    assert!(
        !w.store.host_lost_since_job_start(job).unwrap(),
        "no event yet"
    );
    loss_event(&w, "machine-loss");
    assert!(
        w.store.host_lost_since_job_start(job).unwrap(),
        "machine-loss counts"
    );
    let other = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    assert!(
        !w.store.host_lost_since_job_start(other).unwrap(),
        "registered after the loss"
    );
    w.store
        .set_job_pid(job, std::process::id(), None, Actor::Tick)
        .unwrap();
    assert!(
        !w.store.host_lost_since_job_start(job).unwrap(),
        "started again after the loss"
    );
    loss_event(&w, "machine-loss");
    assert!(
        w.store.host_lost_since_job_start(job).unwrap(),
        "a newer loss counts"
    );
}

#[test]
fn a_job_that_lived_through_a_loss_and_ends_normally_later_is_done() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let argv = exit_now();
    let job = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &argv);
    let child = sleeper();
    w.store
        .set_job_pid(
            job,
            child.id(),
            headwork_adapters::proc::identify(child.id()).as_ref(),
            Actor::Tick,
        )
        .unwrap();
    loss_event(&w, "machine-loss");
    headwork::ops::jobs::note_survivors(&mut w.store, Actor::Tick).unwrap();
    common::end(child);
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    let row = w.store.job(job).unwrap().unwrap();
    assert_eq!(
        row.state,
        JobState::Done,
        "survived the loss, then ended: {row:?}"
    );
}

#[test]
fn lost_jobs_start_checkpoint_first_and_one_that_cannot_start_fails_without_hiding_the_rest() {
    let mut w = world();
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let rerun = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &exit_now());
    let checkpoint = plain_job(&mut w, &task, ParkPolicy::Checkpoint, true, &exit_now());
    let broken = plain_job(&mut w, &task, ParkPolicy::Rerun, true, &[]);
    machine_loss(&w);
    headwork::ops::jobs::refresh(&mut w.store, Actor::Tick).unwrap();
    let shell = headwork_adapters::shell::default_shell();
    let started = headwork::ops::jobs::restart_lost(
        &mut w.store,
        &shell,
        Path::new("no-headwork"),
        Actor::Tick,
    )
    .unwrap();
    let ids: Vec<i64> = started.iter().map(|(job, _)| job.id).collect();
    assert_eq!(
        ids,
        [checkpoint, rerun, broken],
        "checkpoint first: {started:?}"
    );
    assert!(
        started[2].1.starts_with("could not start again"),
        "{started:?}"
    );
    let row = w.store.job(broken).unwrap().unwrap();
    assert_eq!(row.state, JobState::Failed, "{row:?}");
}

const WORKSPACES: &str = "\n[layout]\nmode = \"workspaces\"\n";

fn closing(w: &mut World, slug: &str) -> (Task, headwork_adapters::host::WorkspaceId) {
    let (task, _) = spawn_task(w, slug, false, false);
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    let workspace = w
        .store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_workspace
        .unwrap();
    (task, headwork_adapters::host::WorkspaceId(workspace))
}

#[test]
fn a_task_that_cannot_be_reaped_does_not_stop_the_next() {
    let mut w = world_of("builtin", WORKSPACES);
    let (sand, broken) = closing(&mut w, "sand");
    let (rock, _) = closing(&mut w, "rock");
    w.host.fail_workspace(&broken);
    let env = env!(w);
    let reports = reap(&mut w.store, &env).unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(w.store.task(rock.id).unwrap().state, TaskState::Closed);
    assert_eq!(w.store.task(sand.id).unwrap().state, TaskState::Closing);
    assert_eq!(
        w.store
            .open_finding_keys(headwork_core::FindingId::TickError)
            .unwrap(),
        [format!("tick-error:reap:{}", sand.id)]
    );
}

#[test]
fn a_close_whose_pane_is_in_an_unreadable_session_finishes_and_logs_it() {
    let mut w = world_of("builtin", WORKSPACES);
    let (task, _) = spawn_task(&mut w, "sand", false, false);
    let workspace = w
        .store
        .session_of(task.id)
        .unwrap()
        .unwrap()
        .host_workspace
        .unwrap();
    w.host.fail_listing(
        &headwork_adapters::host::WorkspaceId(workspace),
        "timed out",
    );
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let kinds = event_kinds(&w.store, &task);
    assert!(
        kinds.iter().any(|kind| kind == "pane-left-unknown"),
        "{kinds:?}"
    );
}

#[test]
fn a_close_waiting_on_its_worktree_logs_no_pane_left_unknown() {
    let mut w = world_of("builtin", WORKSPACES);
    let (task, workspace) = closing(&mut w, "sand");
    w.store
        .record_removal_failure(task.id, "error: Permission denied", Actor::User)
        .unwrap();
    w.host.fail_listing(&workspace, "timed out");
    for _ in 0..2 {
        let env = env!(w);
        let report = finish(&mut w.store, &env, task.id).unwrap();
        assert_eq!(report.state, TaskState::Closing, "{report:?}");
        assert!(
            report.pending.as_deref().unwrap().contains("next try in"),
            "{report:?}"
        );
    }
    let kinds = event_kinds(&w.store, &task);
    assert!(
        !kinds.iter().any(|kind| kind == "pane-left-unknown"),
        "{kinds:?}"
    );
}

/// Holds the close claim of `task` as a finisher that took it a minute ago would.
fn hold_claim(w: &World, task: &Task) -> std::fs::File {
    let folder = w.home.root().join("closing");
    std::fs::create_dir_all(&folder).unwrap();
    let claim = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(folder.join(format!("{}.lock", task.id)))
        .unwrap();
    claim.try_lock().unwrap();
    claim
        .set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    claim
}

fn step_file(w: &World, task: &Task) -> PathBuf {
    w.home
        .root()
        .join("closing")
        .join(format!("{}.step", task.id))
}

/// Writes the step file of `task` as a step that began `ago_s` seconds ago.
fn leave_step(w: &World, task: &Task, ago_s: u64) {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .checked_sub(Duration::from_secs(ago_s))
        .unwrap();
    let marker = format!(
        "{{\"step\":\"removing the worktree\",\"since_ms\":{}}}",
        since.as_millis()
    );
    let path = step_file(w, task);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, marker).unwrap();
}

fn event_data(store: &Store, task: &Task, kind: &str) -> Vec<serde_json::Value> {
    store
        .events(EventFilter {
            task: Some(task.id),
            limit: 200,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

fn force_closing(w: &mut World, slug: &str) -> Task {
    let (task, _) = spawn_task(w, slug, false, false);
    w.store
        .transition(task.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    task
}

#[test]
fn a_held_claim_with_a_step_file_names_the_step_and_its_age() {
    let mut w = world();
    let task = force_closing(&mut w, "sand");
    let claim = hold_claim(&w, &task);
    leave_step(&w, &task, 42);
    let env = env!(w);
    let report = finish(&mut w.store, &env, task.id).unwrap();
    drop(claim);
    let data = event_data(&w.store, &task, "close-claimed").pop().unwrap();
    let for_s = data["for_s"].as_u64().unwrap();
    assert!((42..60).contains(&for_s), "{data}");
    assert_eq!(data["step"], "removing the worktree", "{data}");
    assert_eq!(data["note"], "another finisher holds this close", "{data}");
    assert_eq!(
        report.pending.as_deref(),
        Some(
            format!("another finisher is closing this task: removing the worktree, for {for_s} s")
                .as_str()
        )
    );
}

#[test]
fn a_held_claim_without_a_usable_step_file_says_only_that_it_is_held() {
    let mut w = world();
    let task = force_closing(&mut w, "sand");
    let claim = hold_claim(&w, &task);
    let env = env!(w);
    for case in ["missing", "broken", "older than the claim"] {
        match case {
            "broken" => std::fs::write(step_file(&w, &task), "{\"step\":").unwrap(),
            "older than the claim" => leave_step(&w, &task, 3600),
            _ => {}
        }
        let report = finish(&mut w.store, &env, task.id).unwrap();
        assert_eq!(
            report.pending.as_deref(),
            Some("another finisher is closing this task"),
            "{case}"
        );
        assert_eq!(
            event_data(&w.store, &task, "close-claimed").last(),
            Some(&serde_json::json!({ "note": "another finisher holds this close" })),
            "{case}"
        );
    }
    drop(claim);
}

/// A remove command that copies the step file it runs under to `seen-step` beside the main checkout, then fails.
const REMOVE_SEES_STEP: &str =
    "cat '{main}'/../home/closing/*.step > '{main}'/../seen-step; exit 1";

#[test]
fn the_step_file_is_there_during_the_close_and_gone_after_it_succeeds_is_refused_or_fails() {
    let mut w = world_removing(REMOVE_SEES_STEP);
    let (done, _) = spawn_task(&mut w, "done", false, false);
    let (refused, _) = spawn_task(&mut w, "held", false, false);
    let (failed, _) = spawn_task(&mut w, "lost", false, false);
    std::fs::write(w.dir.path().join("demo-held").join("notes.txt"), "mine").unwrap();
    let env = env!(w);

    let report = close(&mut w.store, &env, done.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let seen = std::fs::read_to_string(w.dir.path().join("seen-step")).unwrap();
    assert!(
        seen.contains("\"step\":\"removing the worktree\""),
        "{seen}"
    );
    assert!(!step_file(&w, &done).exists(), "gone after success");

    let report = close(&mut w.store, &env, refused.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closing, "{report:?}");
    assert!(!step_file(&w, &refused).exists(), "gone after a refusal");

    w.store
        .transition(failed.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    leave_step(&w, &failed, 3600);
    let elsewhere = Config::parse_tuned("[machine]\n", "test").unwrap();
    let env = Env {
        config: &elsewhere,
        ..env!(w)
    };
    finish(&mut w.store, &env, failed.id).unwrap_err();
    assert!(!step_file(&w, &failed).exists(), "gone after an error");
}

#[test]
fn a_slow_close_is_logged_once_however_it_ends_and_a_quick_one_not_at_all() {
    let mut w = world_removing("exit 1");
    let (quick, _) = spawn_task(&mut w, "quick", false, false);
    let env = env!(w);
    close(&mut w.store, &env, quick.id, None).unwrap();
    assert!(
        event_data(&w.store, &quick, "close-slow").is_empty(),
        "a quick close logs nothing"
    );

    w.home = w.home.clone().with_slow_close(Duration::ZERO);
    let (done, _) = spawn_task(&mut w, "done", false, false);
    let (refused, _) = spawn_task(&mut w, "held", false, false);
    let (failed, _) = spawn_task(&mut w, "lost", false, false);
    std::fs::write(w.dir.path().join("demo-held").join("notes.txt"), "mine").unwrap();
    let env = env!(w);
    for (task, state) in [(&done, TaskState::Closed), (&refused, TaskState::Closing)] {
        let report = close(&mut w.store, &env, task.id, None).unwrap();
        assert_eq!(report.state, state, "{report:?}");
        let logged = event_data(&w.store, task, "close-slow");
        assert_eq!(logged.len(), 1, "{logged:?}");
        let steps = logged[0]["steps"].as_array().unwrap();
        assert!(
            steps
                .iter()
                .any(|step| step["step"] == "removing the worktree"),
            "{logged:?}"
        );
        let sum: u64 = steps.iter().map(|step| step["ms"].as_u64().unwrap()).sum();
        let total = logged[0]["total_ms"].as_u64().unwrap();
        assert!(
            total.abs_diff(sum) <= u64::try_from(steps.len()).unwrap(),
            "the total is that of the steps: {logged:?}"
        );
    }

    w.store
        .transition(failed.id, &Trigger::ForceClose, Actor::User)
        .unwrap();
    let elsewhere = Config::parse_tuned("[machine]\n", "test").unwrap();
    let failing = Env {
        config: &elsewhere,
        ..env!(w)
    };
    finish(&mut w.store, &failing, failed.id).unwrap_err();
    let logged = event_data(&w.store, &failed, "close-slow");
    assert_eq!(logged.len(), 1, "logged for an error too: {logged:?}");
}

#[test]
fn a_slow_close_counts_the_wait_for_the_launcher() {
    let mut w = world();
    let task = force_closing(&mut w, "sand");
    w.home = w.home.clone().with_slow_close(Duration::ZERO);
    let env = env!(w);
    let report = finish_after(&mut w.store, &env, task.id, FAKE_PID_BASE).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let logged = event_data(&w.store, &task, "close-slow");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(
        logged[0]["steps"][0]["step"], "waiting for the launcher to end",
        "{logged:?}"
    );
}
