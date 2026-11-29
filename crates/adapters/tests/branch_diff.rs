//! `SystemBranchDiff` against real repositories: a local bare origin, a main checkout and a part's worktree.

#![expect(clippy::unwrap_used, reason = "tests fail loudly when git fails")]

use std::path::Path;
use std::process::Command;

use headwork_adapters::branch_diff::{BranchDiff, SystemBranchDiff};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commit_file(dir: &Path, file: &str, message: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, message).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

#[test]
fn the_files_a_branch_adds_are_read_against_the_fetched_base() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let main = dir.path().join("main");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "master"]);
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    commit_file(&main, "migrations/0001_first.sql", "first");
    git(&main, &["push", "-q", "origin", "master", "master:epic"]);
    let worktree = dir.path().join("main-part");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "part",
            worktree.to_str().unwrap(),
        ],
    );
    commit_file(&worktree, "migrations/0002_part.sql", "part");
    commit_file(&worktree, "src/other.rs", "other");
    let diff = SystemBranchDiff;
    diff.fetch(&main).unwrap();
    for folder in ["migrations", "migrations/"] {
        assert_eq!(
            diff.added_files(&worktree, "master", folder).unwrap(),
            ["migrations/0002_part.sql"],
            "{folder}"
        );
    }
    commit_file(&main, "migrations/0003_master.sql", "master");
    git(&main, &["push", "-q", "origin", "master"]);
    diff.fetch(&main).unwrap();
    assert_eq!(
        diff.added_files(&worktree, "master", "migrations").unwrap(),
        ["migrations/0002_part.sql"],
        "what the base gained is not the branch's"
    );
    git(&worktree, &["merge", "-q", "--no-edit", "origin/master"]);
    assert_eq!(
        diff.added_files(&worktree, "epic", "migrations").unwrap(),
        ["migrations/0002_part.sql"],
        "a file the branch took from the default branch is not its own"
    );
    assert!(
        diff.added_files(&worktree, "missing", "migrations")
            .is_err(),
        "an unknown base is an error"
    );
}

#[test]
fn a_fetch_that_cannot_reach_origin_fails() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "master"]);
    git(
        &main,
        &[
            "remote",
            "add",
            "origin",
            dir.path().join("gone.git").to_str().unwrap(),
        ],
    );
    assert!(SystemBranchDiff.fetch(&main).is_err());
}
