//! What each public worktree removal may delete: nothing of a folder git did not check, and the rest of one git stopped
//! removing halfway.

#![expect(clippy::unwrap_used, reason = "tests fail loudly when git fails")]

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use headwork_adapters::spawn::Logged;
use headwork_adapters::worktree::{WorktreeError, Worktrees};
use headwork_core::config::{TaskVars, WorktreeCommand};

fn git(dir: &Path, args: &[&str]) {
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
        .output_logged()
        .unwrap()
        .status;
    assert!(status.success(), "git {args:?}");
}

const TRACKED: [&str; 4] = ["a.txt", "m.txt", "src/lib.rs", "z.txt"];

struct Fixture {
    main: PathBuf,
    worktree: PathBuf,
    /// Declared last so it drops last.
    dir: tempfile::TempDir,
}

impl Fixture {
    fn repository(dir: &Path, name: &str) -> PathBuf {
        let main = dir.join(name);
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "master"]);
        for file in TRACKED {
            std::fs::create_dir_all(main.join(file).parent().unwrap()).unwrap();
            std::fs::write(main.join(file), file).unwrap();
        }
        git(&main, &["add", "."]);
        git(&main, &["commit", "-q", "-m", "init"]);
        main
    }

    /// A repository with a worktree `main-sand` on the branch `sand`, which holds no commits of its own.
    fn with_worktree() -> Self {
        let dir = common::tempdir();
        let main = Self::repository(dir.path(), "main");
        let worktree = dir.path().join("main-sand");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "sand",
                worktree.to_str().unwrap(),
            ],
        );
        Self {
            main,
            worktree,
            dir,
        }
    }

    /// A repository with an empty branch `sand`, beside a `main-sand` that is another repository's worktree.
    fn with_another_repositorys_worktree() -> Self {
        let dir = common::tempdir();
        let main = Self::repository(dir.path(), "main");
        git(&main, &["branch", "sand"]);
        let other = Self::repository(dir.path(), "other");
        let worktree = dir.path().join("main-sand");
        git(
            &other,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "sand",
                worktree.to_str().unwrap(),
            ],
        );
        Self {
            main,
            worktree,
            dir,
        }
    }

    fn run(&self, removal: Removal) -> Result<bool, WorktreeError> {
        let main = self.main.display().to_string();
        let path = self.worktree.display().to_string();
        let vars = TaskVars {
            slug: "sand",
            branch: "sand",
            main: &main,
            worktree: &path,
        };
        let worktrees = Worktrees::new("bash", &self.main);
        let builtin = WorktreeCommand::Builtin;
        match removal {
            Removal::Builtin => worktrees.remove(&builtin, &vars).map(|()| true),
            Removal::Forced => worktrees.remove_forced(&builtin, &vars).map(|()| true),
            Removal::Plain => worktrees.remove_plain(&path),
            Removal::IfPristine => worktrees.remove_if_pristine(&vars),
            Removal::AtPath => worktrees.remove_path(&path).map(|()| true),
            Removal::Detached => worktrees.remove_detached(&path).map(|()| true),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Removal {
    Builtin,
    Forced,
    Plain,
    IfPristine,
    AtPath,
    Detached,
}

const EVERY_REMOVAL: [Removal; 6] = [
    Removal::Builtin,
    Removal::Forced,
    Removal::Plain,
    Removal::IfPristine,
    Removal::AtPath,
    Removal::Detached,
];

fn assert_kept(fixture: &Fixture, removal: Removal, extra: &[&str]) {
    let outcome = fixture.run(removal);
    assert!(
        matches!(outcome, Ok(false) | Err(WorktreeError::Failed { .. })),
        "{removal:?} refuses: {outcome:?}"
    );
    for file in TRACKED.iter().chain(extra) {
        assert!(
            fixture.worktree.join(file).is_file(),
            "{removal:?} keeps {file}"
        );
    }
}

#[test]
fn another_repositorys_worktree_is_kept_through_every_removal() {
    for removal in EVERY_REMOVAL {
        let fixture = Fixture::with_another_repositorys_worktree();
        assert_kept(&fixture, removal, &[".git"]);
    }
}

#[test]
fn a_worktree_without_its_git_file_is_kept_through_every_removal() {
    for removal in EVERY_REMOVAL {
        let fixture = Fixture::with_worktree();
        std::fs::remove_file(fixture.worktree.join(".git")).unwrap();
        std::fs::write(fixture.worktree.join("unsaved.txt"), "unsaved").unwrap();
        assert_kept(&fixture, removal, &["unsaved.txt"]);
    }
}

#[test]
fn a_dirty_worktree_is_refused_by_the_removals_without_force() {
    for removal in [
        Removal::Builtin,
        Removal::Plain,
        Removal::IfPristine,
        Removal::AtPath,
    ] {
        let fixture = Fixture::with_worktree();
        std::fs::write(fixture.worktree.join("unsaved.txt"), "unsaved").unwrap();
        assert_kept(&fixture, removal, &[".git", "unsaved.txt"]);
        assert!(
            fixture
                .dir
                .path()
                .join("main/.git/worktrees/main-sand")
                .is_dir()
        );
    }
}

#[test]
fn a_file_written_after_the_save_stops_the_removal() {
    let fixture = Fixture::with_worktree();
    let worktrees = Worktrees::new("bash", &fixture.main);
    std::fs::write(fixture.worktree.join("a.txt"), "first").unwrap();
    let saved = worktrees.save_kept(&fixture.worktree, "sand").unwrap();
    let again = worktrees.save_kept(&fixture.worktree, "sand").unwrap();
    assert_eq!(saved, again, "the same files give the same commit and tag");
    std::fs::write(fixture.worktree.join("late.txt"), "mine").unwrap();
    let error = worktrees
        .remove_saved(&fixture.worktree, &saved)
        .unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert!(
        fixture.worktree.join("late.txt").exists(),
        "nothing deleted"
    );
    std::fs::remove_file(fixture.worktree.join("late.txt")).unwrap();
    worktrees.remove_saved(&fixture.worktree, &saved).unwrap();
    assert!(!fixture.worktree.exists(), "gone once it matches");
}

#[cfg(windows)]
mod held_file {
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use headwork_core::removal::HALF_REMOVED;

    use super::*;

    const SHARE_READ: u32 = 1;

    fn hold(file: &Path) -> File {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .open(file)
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

    #[test]
    fn a_file_released_during_the_retries_lets_every_removal_finish() {
        for removal in EVERY_REMOVAL {
            let fixture = Fixture::with_worktree();
            let releaser = release_after_git(
                hold(&fixture.worktree.join("m.txt")),
                fixture.main.join(".git/worktrees/main-sand"),
            );
            let outcome = fixture.run(removal);
            releaser.join().unwrap();
            assert!(matches!(outcome, Ok(true)), "{removal:?}: {outcome:?}");
            assert!(!fixture.worktree.exists(), "{removal:?}: folder gone");
        }
    }

    #[test]
    fn a_file_held_throughout_is_reported_as_half_removed_by_every_removal() {
        for removal in EVERY_REMOVAL {
            let fixture = Fixture::with_worktree();
            let handle = hold(&fixture.worktree.join("m.txt"));
            let outcome = fixture.run(removal);
            drop(handle);
            let error = outcome.unwrap_err();
            assert!(
                matches!(error, WorktreeError::HalfRemoved { .. }),
                "{removal:?}: {error}"
            );
            assert!(
                error.to_string().starts_with(HALF_REMOVED),
                "{removal:?}: {error}"
            );
            assert!(
                fixture.worktree.join("m.txt").is_file(),
                "{removal:?}: the held file stays"
            );
            assert!(
                !fixture.worktree.join("a.txt").exists(),
                "{removal:?}: what came before the held file is deleted"
            );
        }
    }
}
