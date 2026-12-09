//! `SystemBranchDiff` against real repositories: a local bare origin, a main checkout and a part's worktree.

#![expect(clippy::unwrap_used, reason = "tests fail loudly when git fails")]

use headwork_adapters::spawn::Logged;
use std::path::Path;
use std::process::Command;

use headwork_adapters::branch_diff::{BranchDiff, SystemBranchDiff};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output_logged()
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
        diff.branch_added_files(&main, "part", "migrations")
            .is_err(),
        "a branch that is not on origin is an error"
    );
    git(&worktree, &["push", "-q", "origin", "part"]);
    diff.fetch(&main).unwrap();
    assert_eq!(
        diff.branch_added_files(&main, "part", "migrations")
            .unwrap(),
        ["migrations/0002_part.sql"],
        "a branch on origin is read without a worktree"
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

#[test]
fn an_unknown_default_branch_is_an_error_not_an_empty_set() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let main = dir.path().join("main");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "trunk"]);
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "trunk"]);
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    commit_file(&main, "migrations/0001_first.sql", "first");
    git(&main, &["push", "-q", "origin", "trunk", "trunk:epic"]);
    git(&origin, &["symbolic-ref", "HEAD", "refs/heads/nowhere"]);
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
    let diff = SystemBranchDiff;
    diff.fetch(&main).unwrap();
    let error = diff
        .added_files(&worktree, "epic", "migrations")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("origin has no HEAD, master or main"),
        "{error}"
    );
}

#[test]
fn a_file_the_default_branch_gained_is_filtered_once_fetched() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.git");
    let main = dir.path().join("main");
    let other = dir.path().join("other");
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
    git(
        dir.path(),
        &["clone", "-q", origin.to_str().unwrap(), "other"],
    );
    commit_file(&other, "migrations/0003_master.sql", "master");
    git(&other, &["push", "-q", "origin", "master"]);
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
    let diff = SystemBranchDiff;
    diff.fetch(&main).unwrap();
    git(
        &worktree,
        &["fetch", "-q", origin.to_str().unwrap(), "master:taken"],
    );
    git(&worktree, &["merge", "-q", "--no-edit", "taken"]);
    git(&main, &["update-ref", "-d", "refs/remotes/origin/master"]);
    git(
        &main,
        &["update-ref", "refs/remotes/origin/master", "origin/epic"],
    );
    assert_eq!(
        diff.added_files(&worktree, "epic", "migrations").unwrap(),
        ["migrations/0002_part.sql", "migrations/0003_master.sql"],
        "a stale origin/master does not yet know the file"
    );
    diff.fetch(&main).unwrap();
    assert_eq!(
        diff.added_files(&worktree, "epic", "migrations").unwrap(),
        ["migrations/0002_part.sql"],
        "once fetched, the file the default branch has is filtered"
    );
}
