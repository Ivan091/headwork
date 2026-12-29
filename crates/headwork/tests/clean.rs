//! `headwork clean` against the fake host, a temporary home and a temporary git repository.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use headwork::home::Home;
use headwork::ops::Env;
use headwork::ops::clean::{
    CleanOptions, CleanReport, GcOutcome, Outcome, WorktreeClean, clean, is_agent_worktree,
};
use headwork::ops::close::{close, close_lock_folder, close_lock_path};
use headwork::ops::spawn::{SpawnRequest, spawn_shaped};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::worktree::same_path;
use headwork_core::{
    Actor, Config, Model, PermissionMode, ProjectName, Slug, TaskRequest, TaskState,
};
use headwork_store::{Store, Task};

const EXE: &str = "S:/bin/headwork.exe";
const DEAD_PID: u32 = 999_999;

struct World {
    root: PathBuf,
    main: PathBuf,
    home: Home,
    config: Config,
    store: Store,
    host: FakeHost,
    brief: PathBuf,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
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

fn world() -> World {
    let dir = common::tempdir();
    let long = std::fs::canonicalize(dir.path()).unwrap();
    let root = PathBuf::from(long.display().to_string().trim_start_matches(r"\\?\"));
    let main = root.join("demo");
    common::new_repo(&main);
    let main_text = main.display().to_string().replace('\\', "/");
    let text = format!(
        "[machine]\n\n[project.demo]\nmain = \"{main_text}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"deliver\"\nmain_only = [\"probe\"]\n"
    );
    let config = Config::parse_tuned(&text, "test").unwrap();
    let home = Home::at(Some(root.join("home")))
        .unwrap()
        .with_claude_json(root.join(".claude.json"))
        .with_claude_dir(root.join(".claude"));
    let mut store = home.open_store().unwrap();
    store.sync_projects(&config).unwrap();
    let brief = root.join("brief.md");
    std::fs::write(&brief, "# Task\n").unwrap();
    World {
        _dir: dir,
        root,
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

fn spawn_task(w: &mut World, slug: &str, in_main: bool) -> Task {
    let request = SpawnRequest {
        holds: headwork_core::backlog::TaskHolds::default(),
        request: TaskRequest {
            project: ProjectName::new("demo").unwrap(),
            slug: Slug::new(slug).unwrap(),
            kind: if in_main { "probe" } else { "task" }.to_owned(),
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
    let env = env!(w);
    spawn_shaped(&mut w.store, &env, &request, headwork_core::TaskShape::Lead)
        .unwrap()
        .0
}

/// A closed task whose worktree stayed behind, as one kept at close does.
fn closed_with_worktree(w: &mut World, slug: &str) -> PathBuf {
    let task = spawn_task(w, slug, false);
    w.store
        .set_worktree_state(task.id, "kept", Actor::User)
        .unwrap();
    let env = env!(w);
    let report = close(&mut w.store, &env, task.id, None).unwrap();
    assert_eq!(report.state, TaskState::Closed, "{report:?}");
    let worktree = w.root.join(format!("demo-{slug}"));
    assert!(worktree.is_dir(), "kept");
    worktree
}

fn run(w: &mut World, dry_run: bool, gc: bool) -> CleanReport {
    let env = env!(w);
    clean(&mut w.store, &env, CleanOptions { dry_run, gc }).unwrap()
}

fn entry<'a>(report: &'a CleanReport, path: &Path) -> &'a WorktreeClean {
    let wanted = path.display().to_string().replace('\\', "/");
    report.projects[0]
        .worktrees
        .iter()
        .find(|worktree| same_path(Path::new(&worktree.path), path))
        .unwrap_or_else(|| panic!("{wanted} not in {report:?}"))
}

fn left_reason(worktree: &WorktreeClean) -> &str {
    match &worktree.outcome {
        Outcome::Left { reason } => reason,
        other @ (Outcome::WouldRemove
        | Outcome::Removed
        | Outcome::WouldPrune
        | Outcome::Pruned
        | Outcome::WouldSave { .. }
        | Outcome::Saved { .. }
        | Outcome::Failed { .. }) => panic!("not left: {other:?}"),
    }
}

fn agent_worktree(w: &World, name: &str) -> PathBuf {
    let path = w.main.join(".claude/worktrees").join(name);
    let text = path.display().to_string().replace('\\', "/");
    git(&w.main, &["worktree", "add", "-q", "-b", name, &text]);
    path
}

fn lock(w: &World, path: &Path, reason: &str) {
    let text = path.display().to_string().replace('\\', "/");
    git(&w.main, &["worktree", "lock", "--reason", reason, &text]);
}

#[test]
fn a_closed_tasks_leftover_worktree_is_planned_then_removed() {
    let mut w = world();
    let worktree = closed_with_worktree(&mut w, "sand");
    let planned = run(&mut w, true, false);
    assert!(planned.dry_run, "a dry run");
    let item = entry(&planned, &worktree);
    assert_eq!(item.outcome, Outcome::WouldRemove, "{item:?}");
    assert_eq!(item.owner, "task demo-sand", "{item:?}");
    assert!(worktree.is_dir(), "a dry run changes nothing");

    let done = run(&mut w, false, false);
    assert_eq!(
        entry(&done, &worktree).outcome,
        Outcome::Removed,
        "{done:?}"
    );
    assert!(!worktree.exists(), "gone");
    assert!(branch_exists(&w.main, "sand"), "its branch stays");
    let task = w.store.find_task("demo-sand").unwrap();
    let row = task.map(|task| w.store.worktree_of(task.id).unwrap().unwrap());
    assert_eq!(row.unwrap().state, "removed", "recorded");
    assert!(!done.failed(), "{done:?}");
}

#[test]
fn clean_tries_a_kept_worktree_whose_old_failures_are_still_on_record() {
    let mut w = world();
    let worktree = closed_with_worktree(&mut w, "sand");
    let task = w.store.find_task("demo-sand").unwrap().unwrap();
    w.store
        .record_removal_failure(task.id, "stale: Permission denied", Actor::User)
        .unwrap();
    let done = run(&mut w, false, false);
    assert_eq!(
        entry(&done, &worktree).outcome,
        Outcome::Removed,
        "{done:?}"
    );
    assert!(!worktree.exists(), "gone");
}

#[test]
fn a_live_tasks_worktree_is_left_with_its_reason() {
    let mut w = world();
    spawn_task(&mut w, "rock", false);
    let live = w.root.join("demo-rock");
    let report = run(&mut w, false, false);
    assert!(
        left_reason(entry(&report, &live)).contains("spawning"),
        "{report:?}"
    );
    assert!(live.is_dir(), "a live task's worktree stays");
}

#[test]
fn a_worktree_no_task_owns_is_listed_and_left() {
    let mut w = world();
    let other = w.root.join("demo-by-hand");
    let text = other.display().to_string().replace('\\', "/");
    git(&w.main, &["worktree", "add", "-q", "--detach", &text]);
    let report = run(&mut w, false, false);
    let item = entry(&report, &other);
    assert_eq!(item.owner, "nobody", "{item:?}");
    assert!(left_reason(item).contains("no headwork task"), "{item:?}");
    assert!(other.is_dir(), "left");
}

#[test]
fn a_merged_agent_worktree_whose_agent_is_gone_goes_with_its_branch() {
    let mut w = world();
    let path = agent_worktree(&w, "agent-done");
    lock(
        &w,
        &path,
        &format!("claude agent agent-done (pid {DEAD_PID})"),
    );
    assert!(is_agent_worktree(&w.main, &path), "recognised");
    let planned = run(&mut w, true, false);
    let item = entry(&planned, &path);
    assert_eq!(item.outcome, Outcome::WouldRemove, "{item:?}");
    assert_eq!(item.owner, "agent", "{item:?}");

    let done = run(&mut w, false, false);
    assert_eq!(entry(&done, &path).outcome, Outcome::Removed, "{done:?}");
    assert!(!path.exists(), "gone");
    assert!(
        !branch_exists(&w.main, "agent-done"),
        "merged branch deleted"
    );
}

#[test]
fn an_agent_worktree_whose_agent_runs_or_whose_work_is_unmerged_stays() {
    let mut w = world();
    let running = agent_worktree(&w, "agent-running");
    lock(
        &w,
        &running,
        &format!("claude agent agent-running (pid {})", std::process::id()),
    );
    let unmerged = agent_worktree(&w, "agent-unmerged");
    git(
        &unmerged,
        &["commit", "-q", "--allow-empty", "-m", "only here"],
    );
    let dirty = agent_worktree(&w, "agent-dirty");
    std::fs::write(dirty.join("scratch.txt"), "x").unwrap();
    let foreign = agent_worktree(&w, "agent-foreign");
    lock(&w, &foreign, "on a removable disk");

    let report = run(&mut w, false, false);
    assert!(
        left_reason(entry(&report, &running)).contains("still runs"),
        "{report:?}"
    );
    assert!(
        left_reason(entry(&report, &unmerged)).contains("lacks"),
        "{report:?}"
    );
    assert!(
        left_reason(entry(&report, &dirty)).contains("uncommitted"),
        "{report:?}"
    );
    assert!(
        left_reason(entry(&report, &foreign)).contains("removable disk"),
        "{report:?}"
    );
    for path in [&running, &unmerged, &dirty, &foreign] {
        assert!(path.is_dir(), "{} stays", path.display());
    }
    assert!(branch_exists(&w.main, "agent-unmerged"), "its work stays");
}

#[test]
fn an_agent_worktree_whose_work_landed_as_another_commit_goes_and_keeps_its_branch() {
    let mut w = world();
    let path = agent_worktree(&w, "agent-squashed");
    std::fs::write(path.join("a.txt"), "one").unwrap();
    git(&path, &["add", "a.txt"]);
    git(&path, &["commit", "-q", "-m", "feat: the change"]);
    std::fs::write(w.main.join("a.txt"), "one, reviewed").unwrap();
    git(&w.main, &["add", "a.txt"]);
    git(&w.main, &["commit", "-q", "-m", "feat: the change"]);

    let report = run(&mut w, false, false);
    let item = entry(&report, &path);
    assert_eq!(item.outcome, Outcome::Removed, "{item:?}");
    assert!(item.note.as_deref().unwrap().contains("kept"), "{item:?}");
    assert!(!path.exists(), "gone");
    assert!(branch_exists(&w.main, "agent-squashed"), "its branch stays");
}

#[test]
fn an_agent_worktree_whose_folder_is_gone_is_forgotten() {
    let mut w = world();
    let path = agent_worktree(&w, "agent-stale");
    lock(
        &w,
        &path,
        &format!("claude agent agent-stale (pid {DEAD_PID})"),
    );
    std::fs::remove_dir_all(&path).unwrap();
    let planned = run(&mut w, true, false);
    assert_eq!(
        entry(&planned, &path).outcome,
        Outcome::WouldPrune,
        "{planned:?}"
    );
    let done = run(&mut w, false, false);
    assert_eq!(entry(&done, &path).outcome, Outcome::Pruned, "{done:?}");
    let again = run(&mut w, false, false);
    assert!(again.projects[0].worktrees.is_empty(), "{again:?}");
}

#[test]
fn gc_runs_only_where_no_main_only_task_runs() {
    let mut w = world();
    let planned = run(&mut w, true, true);
    assert_eq!(
        planned.projects[0].gc,
        Some(GcOutcome::WouldRun),
        "{planned:?}"
    );
    let ran = run(&mut w, false, true);
    assert_eq!(ran.projects[0].gc, Some(GcOutcome::Ran), "{ran:?}");
    let quiet = run(&mut w, false, false);
    assert_eq!(quiet.projects[0].gc, None, "only when asked");

    spawn_task(&mut w, "probe", true);
    let skipped = run(&mut w, false, true);
    match &skipped.projects[0].gc {
        Some(GcOutcome::Skipped { reason }) => {
            assert!(reason.contains("demo-probe"), "{reason}");
        }
        other => panic!("not skipped: {other:?}"),
    }
}

#[test]
fn clean_deletes_the_close_locks_and_step_files_of_closed_tasks_only() {
    let mut w = world();
    let closed = spawn_task(&mut w, "sand", false);
    let held = spawn_task(&mut w, "silt", false);
    let live = spawn_task(&mut w, "salt", false);
    let env = env!(w);
    for task in [&closed, &held] {
        let report = close(&mut w.store, &env, task.id, None).unwrap();
        assert_eq!(report.state, TaskState::Closed, "{report:?}");
    }
    let root = w.home.root().to_path_buf();
    let folder = close_lock_folder(&root);
    std::fs::create_dir_all(&folder).unwrap();
    let closed_lock = close_lock_path(&root, closed.id);
    let held_lock = close_lock_path(&root, held.id);
    let live_lock = close_lock_path(&root, live.id);
    let orphan_lock = close_lock_path(&root, headwork_store::TaskId(9999));
    let stray = folder.join("notes.txt");
    let named_oddly = folder.join("x.lock");
    for path in [
        &closed_lock,
        &held_lock,
        &live_lock,
        &orphan_lock,
        &stray,
        &named_oddly,
    ] {
        std::fs::write(path, "").unwrap();
    }
    let step = |name: &str| folder.join(format!("{name}.step"));
    let closed_step = step(&closed.id.to_string());
    let held_step = step(&held.id.to_string());
    let live_step = step(&live.id.to_string());
    let orphan_step = step("9999");
    for path in [&closed_step, &held_step, &live_step, &orphan_step] {
        std::fs::write(path, "").unwrap();
    }
    let holder = std::fs::OpenOptions::new()
        .write(true)
        .open(&held_lock)
        .unwrap();
    holder.try_lock().unwrap();

    let planned = run(&mut w, true, false);
    assert_eq!(planned.locks.removed, 2, "{planned:?}");
    assert!(
        closed_lock.exists() && closed_step.exists(),
        "a dry run changes nothing"
    );

    let done = run(&mut w, false, false);
    assert_eq!(done.locks.removed, 2, "{done:?}");
    assert!(done.locks.errors.is_empty(), "{done:?}");
    assert!(!closed_lock.exists(), "the closed task's lock went");
    assert!(!closed_step.exists(), "and its left step file");
    for stays in [&held_step, &live_step, &orphan_step] {
        assert!(stays.exists(), "{stays:?} stays");
    }
    assert!(held_lock.exists(), "a lock a finisher holds stays");
    for stays in [&live_lock, &orphan_lock, &stray, &named_oddly] {
        assert!(stays.exists(), "{stays:?} stays");
    }
}

/// Kept worktrees of closed tasks: each case runs the dry run first, which must plan what the real run then does.
mod kept {
    use headwork_core::kept::SAVE_LIMIT_BYTES;

    use super::*;

    const FILES: [(&str, &str); 6] = [
        (".gitignore", "target/\n*.log\n!keep.log\n"),
        ("a.txt", "a\n"),
        ("b.txt", "b\n"),
        ("docs/.gitignore", "draft.md\n"),
        ("docs/plan.md", "plan\n"),
        ("src/lib.rs", "lib\n"),
    ];

    fn kept_world() -> (World, PathBuf) {
        let mut w = world();
        for (name, text) in FILES {
            write(&w.main, name, text);
        }
        git(&w.main, &["add", "."]);
        git(&w.main, &["commit", "-q", "-m", "files"]);
        let folder = closed_with_worktree(&mut w, "sand");
        write(&folder, "target/debug/out.bin", "built");
        write(&folder, "run.log", "ran");
        write(&folder, "docs/draft.md", "ignored by a nested file");
        (w, folder)
    }

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn rev(dir: &Path, name: &str) -> String {
        git(
            dir,
            &["rev-parse", "--verify", &format!("{name}^{{commit}}")],
        )
        .trim()
        .to_owned()
    }

    fn state_of(w: &World) -> String {
        let task = w.store.find_task("demo-sand").unwrap().unwrap();
        w.store.worktree_of(task.id).unwrap().unwrap().state
    }

    /// Makes git forget the folder as a removal that stopped halfway does: its `.git` link and some files are gone.
    fn forget(w: &World, folder: &Path) {
        std::fs::remove_file(folder.join(".git")).unwrap();
        std::fs::remove_file(folder.join(".gitignore")).unwrap();
        std::fs::remove_file(folder.join("a.txt")).unwrap();
        git(&w.main, &["worktree", "prune"]);
    }

    fn refs(w: &World) -> String {
        git(&w.main, &["for-each-ref"])
    }

    fn dry(w: &mut World, folder: &Path) -> Outcome {
        let before = refs(w);
        let outcome = entry(&run(w, true, false), folder).outcome.clone();
        assert!(folder.exists(), "a dry run removes nothing");
        assert_eq!(refs(w), before, "a dry run makes no tag");
        assert_eq!(state_of(w), "kept", "a dry run records nothing");
        outcome
    }

    fn real(w: &mut World, folder: &Path) -> Outcome {
        let outcome = entry(&run(w, false, false), folder).outcome.clone();
        let scratch: Vec<_> = std::fs::read_dir(w.main.join(".git"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("headwork-kept"))
            .collect();
        assert!(scratch.is_empty(), "no scratch folder stays: {scratch:?}");
        outcome
    }

    fn goes(w: &mut World, folder: &Path) {
        assert_eq!(dry(w, folder), Outcome::WouldRemove, "dry run");
        assert_eq!(real(w, folder), Outcome::Removed, "real run");
        assert!(!folder.exists(), "gone");
        assert_eq!(state_of(w), "removed", "recorded");
    }

    fn stays(w: &mut World, folder: &Path, why: &str) {
        for outcome in [dry(w, folder), real(w, folder)] {
            let Outcome::Left { reason } = outcome else {
                panic!("{why}: not left: {outcome:?}");
            };
            assert!(reason.contains(why), "{why}: {reason}");
        }
        assert!(folder.is_dir(), "{why}: stays");
        assert_eq!(state_of(w), "kept", "{why}: still kept");
    }

    fn is_saved(w: &mut World, folder: &Path) -> String {
        let planned = dry(w, folder);
        let Outcome::WouldSave { files: expected } = planned else {
            panic!("not to be saved: {planned:?}");
        };
        let done = real(w, folder);
        let Outcome::Saved { files, tag } = done else {
            panic!("not saved: {done:?}");
        };
        assert_eq!(files, expected, "the files the dry run named");
        assert!(!folder.exists(), "gone");
        assert_eq!(state_of(w), "removed", "recorded");
        tag
    }

    #[test]
    fn a_clean_unmerged_worktree_goes_with_its_commit_tagged_and_its_branch_kept() {
        let (mut w, folder) = kept_world();
        write(&folder, "new.txt", "new");
        git(&folder, &["add", "."]);
        git(&folder, &["commit", "-q", "-m", "work"]);
        let head = rev(&folder, "HEAD");
        goes(&mut w, &folder);
        assert_eq!(rev(&w.main, "refs/tags/backup/sand"), head, "tagged");
        assert_eq!(rev(&w.main, "refs/heads/sand"), head, "branch stays");
    }

    #[test]
    fn the_commit_checked_out_is_tagged_not_the_recorded_branch_and_no_script_runs() {
        let (mut w, folder) = kept_world();
        let text = w.main.display().to_string().replace('\\', "/");
        w.config = Config::parse_tuned(
            &format!(
                "[machine]\n\n[project.demo]\nmain = \"{text}\"\nworktree_new = \"builtin\"\n\
                 worktree_remove = \"exit 1\"\nworktree_path = \"{{main}}-{{slug}}\"\ndeliver = \"pr\"\n\
                 merge = \"deliver\"\n"
            ),
            "test",
        )
        .unwrap();
        git(&folder, &["switch", "-q", "-c", "other"]);
        git(
            &folder,
            &["commit", "-q", "--allow-empty", "-m", "other work"],
        );
        let head = rev(&folder, "HEAD");
        goes(&mut w, &folder);
        assert_eq!(rev(&w.main, "refs/tags/backup/sand"), head, "tagged");
        assert_eq!(rev(&w.main, "refs/heads/other"), head, "branch stays");
    }

    #[test]
    fn a_tag_on_another_commit_is_not_moved() {
        let (mut w, folder) = kept_world();
        git(&w.main, &["tag", "backup/sand", "HEAD~1"]);
        let old = rev(&w.main, "backup/sand");
        let head = rev(&folder, "HEAD");
        goes(&mut w, &folder);
        assert_eq!(rev(&w.main, "backup/sand"), old, "not moved");
        let second = format!("backup/sand-{}", head.get(..7).unwrap());
        assert_eq!(rev(&w.main, &second), head, "a second tag");
    }

    #[test]
    fn uncommitted_files_are_saved_as_a_tagged_commit_before_the_folder_goes() {
        let (mut w, folder) = kept_world();
        git(
            &folder,
            &["commit", "-q", "--allow-empty", "-m", "unmerged"],
        );
        let head = rev(&folder, "HEAD");
        write(&folder, "a.txt", "changed\n");
        std::fs::remove_file(folder.join("b.txt")).unwrap();
        write(&folder, "deep/er/new.txt", "new\n");
        write(&folder, "staged.txt", "staged\n");
        git(&folder, &["add", "staged.txt"]);
        let tag = is_saved(&mut w, &folder);
        assert_eq!(tag, "backup/sand-work", "tag");
        let show = |name: &str| git(&w.main, &["show", &format!("{tag}:{name}")]);
        assert_eq!(show("a.txt").trim(), "changed", "modified");
        assert_eq!(show("deep/er/new.txt").trim(), "new", "untracked");
        assert_eq!(show("staged.txt").trim(), "staged", "staged");
        let names = git(&w.main, &["ls-tree", "-r", "--name-only", &tag]);
        assert!(!names.contains("b.txt"), "deleted: {names}");
        assert!(!names.contains("out.bin"), "ignored: {names}");
        assert_eq!(rev(&w.main, &format!("{tag}~1")), head, "on the commit");
        assert_eq!(rev(&w.main, "refs/heads/sand"), head, "no branch moved");
        assert!(refs(&w).contains("refs/tags/backup/sand-work"), "a tag");
    }

    #[test]
    fn staged_content_the_folder_no_longer_has_is_saved_too() {
        let (mut w, folder) = kept_world();
        write(&folder, "a.txt", "staged version\n");
        git(&folder, &["add", "a.txt"]);
        write(&folder, "a.txt", "a\n");
        let tag = is_saved(&mut w, &folder);
        let staged = git(&w.main, &["show", &format!("{tag}~1:a.txt")]);
        assert_eq!(staged.trim(), "staged version", "in the commit before");
        let last = git(&w.main, &["show", &format!("{tag}:a.txt")]);
        assert_eq!(last.trim(), "a", "the folder's version last");
    }

    #[test]
    fn a_change_hidden_from_git_status_is_saved() {
        let (mut w, folder) = kept_world();
        git(&folder, &["update-index", "--assume-unchanged", "a.txt"]);
        write(&folder, "a.txt", "hidden\n");
        let tag = is_saved(&mut w, &folder);
        let saved = git(&w.main, &["show", &format!("{tag}:a.txt")]);
        assert_eq!(saved.trim(), "hidden", "saved");
    }

    #[test]
    fn more_uncommitted_bytes_than_the_limit_stay() {
        let (mut w, folder) = kept_world();
        std::fs::File::create(folder.join("big.dat"))
            .unwrap()
            .set_len(SAVE_LIMIT_BYTES + 1)
            .unwrap();
        stays(&mut w, &folder, "big.dat");
    }

    #[test]
    fn a_locked_worktree_an_unfinished_merge_and_a_nested_repository_stay() {
        let (mut w, folder) = kept_world();
        lock(&w, &folder, "on a removable disk");
        stays(&mut w, &folder, "removable disk");
        let text = folder.display().to_string().replace('\\', "/");
        git(&w.main, &["worktree", "unlock", &text]);

        let git_dir = git(&folder, &["rev-parse", "--absolute-git-dir"]);
        let merge = Path::new(git_dir.trim()).join("MERGE_HEAD");
        std::fs::write(&merge, rev(&folder, "HEAD")).unwrap();
        stays(&mut w, &folder, "a merge is in progress");
        std::fs::remove_file(&merge).unwrap();

        let inner = folder.join("inner");
        common::new_repo(&inner);
        stays(&mut w, &folder, "another repository");
        std::fs::remove_dir_all(&inner).unwrap();

        let nested = folder.join("target").join("nested");
        let nested = nested.display().to_string().replace('\\', "/");
        git(&w.main, &["worktree", "add", "-q", "--detach", &nested]);
        stays(&mut w, &folder, "another worktree is inside it");
    }

    #[test]
    fn a_folder_a_task_that_is_not_closed_also_records_stays() {
        let (mut w, folder) = kept_world();
        let live = spawn_task(&mut w, "rock", false);
        let same = format!("{}/", folder.display().to_string().replace('\\', "/"));
        w.store
            .record_helper_worktree(live.id, &same, "sand", Actor::User)
            .unwrap();
        stays(&mut w, &folder, "demo-rock");
    }

    #[test]
    fn a_forgotten_folder_that_equals_its_commit_goes() {
        let (mut w, folder) = kept_world();
        write(&folder, "b.txt", "b\r\n");
        git(&w.main, &["config", "core.autocrlf", "true"]);
        forget(&w, &folder);
        goes(&mut w, &folder);
    }

    #[test]
    fn a_forgotten_folder_with_a_file_of_its_own_stays() {
        for (name, text) in [
            ("notes.txt", "mine"),
            ("src/lib.rs", "changed\n"),
            ("src/deep/notes.txt", "mine"),
            ("b.txt/inside.txt", "mine"),
        ] {
            let (mut w, folder) = kept_world();
            forget(&w, &folder);
            if name.starts_with("b.txt") {
                std::fs::remove_file(folder.join("b.txt")).unwrap();
            }
            write(&folder, name, text);
            stays(&mut w, &folder, name.split('/').next().unwrap());
            assert_eq!(
                std::fs::read_to_string(folder.join(name)).unwrap(),
                text,
                "{name}"
            );
        }
    }

    #[test]
    fn only_the_commits_own_ignore_files_count_for_a_forgotten_folder() {
        let (mut w, folder) = kept_world();
        forget(&w, &folder);
        write(&folder, "mine/.gitignore", "*\n");
        write(&folder, "mine/notes.txt", "mine");
        stays(&mut w, &folder, "mine/notes.txt");

        let (mut w, folder) = kept_world();
        forget(&w, &folder);
        write(&w.main, ".git/info/exclude", "notes.txt\n");
        write(&folder, "notes.txt", "mine");
        stays(&mut w, &folder, "notes.txt");
    }

    #[test]
    fn a_forgotten_folder_with_no_commit_to_compare_with_stays() {
        let (mut w, folder) = kept_world();
        forget(&w, &folder);
        git(&w.main, &["branch", "-D", "sand"]);
        stays(&mut w, &folder, "no backup tag or branch");
    }

    #[test]
    fn a_forgotten_folder_is_compared_with_the_commit_its_files_were_saved_in() {
        let (mut w, folder) = kept_world();
        write(&folder, "notes.txt", "mine");
        git(&folder, &["add", "notes.txt"]);
        git(&folder, &["commit", "-q", "-m", "saved"]);
        git(&w.main, &["tag", "backup/sand-work", "sand"]);
        forget(&w, &folder);
        git(&w.main, &["branch", "-f", "sand", "HEAD"]);
        goes(&mut w, &folder);
    }

    #[test]
    fn a_folder_that_is_gone_is_recorded_removed() {
        let (mut w, folder) = kept_world();
        std::fs::remove_dir_all(&folder).unwrap();
        let planned = run(&mut w, true, false);
        assert_eq!(
            entry(&planned, &folder).outcome,
            Outcome::WouldPrune,
            "{planned:?}"
        );
        assert_eq!(state_of(&w), "kept", "a dry run records nothing");
        assert_eq!(real(&mut w, &folder), Outcome::Pruned, "forgotten");
        assert_eq!(state_of(&w), "removed", "recorded");
    }

    #[test]
    fn a_helper_worktree_is_settled_like_a_tasks_own() {
        let (mut w, own) = kept_world();
        let task = w.store.find_task("demo-sand").unwrap().unwrap();
        let folder = w.root.join("demo-part");
        let text = folder.display().to_string().replace('\\', "/");
        git(&w.main, &["worktree", "add", "-q", "-b", "part", &text]);
        w.store
            .record_helper_worktree(task.id, &text, "part", Actor::User)
            .unwrap();
        w.store
            .set_helper_worktree_state(task.id, &text, "kept", Actor::User)
            .unwrap();
        write(&folder, "new.txt", "new");
        let report = run(&mut w, false, false);
        let item = entry(&report, &folder);
        assert!(
            matches!(&item.outcome, Outcome::Saved { tag, .. } if tag == "backup/part-work"),
            "{item:?}"
        );
        assert_eq!(item.owner, "helper of demo-sand", "{item:?}");
        assert!(!folder.exists() && !own.exists(), "both gone");
        assert!(w.store.kept_worktrees().unwrap().is_empty(), "no row left");
    }

    #[test]
    fn a_repository_in_an_ignored_folder_keeps_the_worktree_unless_a_build_made_it() {
        for is_forgotten in [false, true] {
            let (mut w, folder) = kept_world();
            common::new_repo(&folder.join("target").join("fixture"));
            let clone = folder.join("clone.log");
            common::new_repo(&clone);
            if is_forgotten {
                forget(&w, &folder);
            }
            stays(&mut w, &folder, "clone.log");
            assert!(clone.join(".git").is_dir(), "untouched");
            std::fs::remove_dir_all(&clone).unwrap();
            goes(&mut w, &folder);
        }
    }

    #[test]
    fn a_file_an_ignore_file_takes_back_counts_as_work() {
        let (mut w, folder) = kept_world();
        forget(&w, &folder);
        write(&folder, "keep.log", "mine");
        stays(&mut w, &folder, "keep.log");
    }

    #[test]
    fn a_folder_that_is_another_repository_stays() {
        let (mut w, folder) = kept_world();
        forget(&w, &folder);
        let other = w.root.join("other");
        common::new_repo(&other);
        std::fs::write(folder.join(".git"), "gitdir: ../other/.git\n").unwrap();
        stays(&mut w, &folder, "another repository");
        std::fs::remove_file(folder.join(".git")).unwrap();
        std::fs::rename(other.join(".git"), folder.join(".git")).unwrap();
        stays(&mut w, &folder, "another repository");
        assert!(folder.join(".git").is_dir(), "its history stays");
    }

    #[test]
    fn a_submodule_keeps_the_worktree() {
        let (mut w, folder) = kept_world();
        let link = format!("160000,{},sub", rev(&folder, "HEAD"));
        git(&folder, &["update-index", "--add", "--cacheinfo", &link]);
        git(&folder, &["commit", "-q", "-m", "a submodule"]);
        std::fs::create_dir(folder.join("sub")).unwrap();
        stays(&mut w, &folder, "a submodule");
        write(&folder, "new.txt", "new");
        stays(&mut w, &folder, "a submodule");
    }

    #[test]
    fn a_tag_that_cannot_be_made_leaves_the_folder_and_reports_the_failure() {
        for (blocker, is_dirty) in [("backup/sand/x", false), ("backup/sand-work/x", true)] {
            let (mut w, folder) = kept_world();
            git(&w.main, &["tag", blocker]);
            if is_dirty {
                write(&folder, "new.txt", "new");
            }
            let outcome = real(&mut w, &folder);
            assert!(
                matches!(outcome, Outcome::Failed { .. }),
                "{blocker}: {outcome:?}"
            );
            assert!(folder.join("a.txt").exists(), "{blocker}: nothing deleted");
            assert_eq!(state_of(&w), "kept", "{blocker}: still kept");
        }
    }

    #[test]
    fn a_running_session_and_an_open_worktree_inside_keep_the_folder() {
        let (mut w, folder) = kept_world();
        let session = |w: &World, state: &str| {
            rusqlite::Connection::open(w.home.store_path())
                .unwrap()
                .execute("UPDATE sessions SET state = ?1", [state])
                .unwrap();
        };
        session(&w, "live");
        stays(&mut w, &folder, "still runs");
        session(&w, "ended");
        let live = spawn_task(&mut w, "rock", false);
        let inside = format!(
            "{}/target/part",
            folder.display().to_string().replace('\\', "/")
        );
        w.store
            .record_helper_worktree(live.id, &inside, "part", Actor::User)
            .unwrap();
        stays(&mut w, &folder, "demo-rock");
    }

    #[test]
    fn a_worktree_the_user_said_to_keep_stays() {
        let (mut w, folder) = kept_world();
        let task = w.store.find_task("demo-sand").unwrap().unwrap();
        w.store
            .open_topic_ask(
                task.id,
                "worktree",
                "keep or delete?",
                &["Keep it".to_owned(), "Delete it".to_owned()],
                Actor::Tick,
            )
            .unwrap();
        let ask = w.store.topic_ask(task.id, "worktree").unwrap().unwrap();
        w.store.answer_ask(ask.id, "Keep it", Actor::User).unwrap();
        stays(&mut w, &folder, "answered Keep");
        w.store.set_ask_topic(ask.id, "worktree-handled").unwrap();
        stays(&mut w, &folder, "answered Keep");
    }

    #[test]
    fn a_missing_folder_that_may_come_back_stays_on_record() {
        let left = |w: &mut World, why: &str| {
            let task = w.store.find_task("demo-sand").unwrap().unwrap();
            let path = PathBuf::from(w.store.worktree_of(task.id).unwrap().unwrap().path);
            let report = run(w, false, false);
            let reason = left_reason(entry(&report, &path));
            assert!(reason.contains(why), "{why}: {reason}");
            assert_eq!(state_of(w), "kept", "{why}: still kept");
        };
        let (mut w, folder) = kept_world();
        lock(&w, &folder, "on a removable disk");
        std::fs::remove_dir_all(&folder).unwrap();
        left(&mut w, "removable disk");

        let (mut w, _folder) = kept_world();
        let away = w.root.join("unplugged").join("demo-sand");
        rusqlite::Connection::open(w.home.store_path())
            .unwrap()
            .execute(
                "UPDATE worktrees SET path = ?1",
                [away.display().to_string().replace('\\', "/")],
            )
            .unwrap();
        left(&mut w, "can be reached");
    }

    #[cfg(windows)]
    mod on_windows {
        use super::*;

        fn junction(link: &Path, target: &Path) {
            let made = Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output_logged()
                .unwrap();
            assert!(made.status.success(), "mklink: {made:?}");
        }

        #[test]
        fn a_junction_that_leads_out_of_the_folder_keeps_it_and_its_target() {
            let (mut w, folder) = kept_world();
            let outside = w.root.join("outside");
            write(&outside, "precious.txt", "mine");
            junction(&folder.join("target").join("link"), &outside);
            stays(&mut w, &folder, "a link to a folder outside it");
            assert!(outside.join("precious.txt").exists(), "target untouched");
        }

        #[test]
        fn a_forgotten_folder_goes_without_following_its_junctions() {
            let (mut w, folder) = kept_world();
            let outside = w.root.join("outside");
            write(&outside, "precious.txt", "mine");
            junction(&folder.join("target").join("link"), &outside);
            forget(&w, &folder);
            goes(&mut w, &folder);
            assert!(outside.join("precious.txt").exists(), "target untouched");
        }

        #[test]
        fn a_forgotten_folder_with_a_path_over_260_characters_goes() {
            let (mut w, folder) = kept_world();
            let mut deep = PathBuf::from("target");
            for _ in 0..8 {
                deep.push("a-folder-name-of-forty-characters-0123456");
            }
            let deep = folder.join(deep).join("f.txt");
            assert!(deep.as_os_str().len() > 260, "long");
            std::fs::create_dir_all(deep.parent().unwrap()).unwrap();
            std::fs::write(&deep, "built").unwrap();
            forget(&w, &folder);
            goes(&mut w, &folder);
        }
    }
}
