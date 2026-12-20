//! `headwork project add`, `remove` and `list` against a temporary `HEADWORK_HOME`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::Path;
use std::process::{Command, Output};

fn headwork(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env_remove("HEADWORK_SESSION")
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

fn out(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn err(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn config_ok(home: &Path) {
    let check = headwork(home, &["config", "check"]);
    assert!(check.status.success(), "{}{}", out(&check), err(&check));
}

fn repo(parent: &Path, name: &str) -> std::path::PathBuf {
    let main = parent.join(name);
    common::new_repo(&main);
    main
}

fn config_text(home: &Path) -> String {
    std::fs::read_to_string(home.join("config.toml")).unwrap()
}

#[test]
fn add_creates_a_missing_config() {
    let home = common::tempdir();
    let work = common::tempdir();
    let main = repo(work.path(), "alpha");
    let added = headwork(home.path(), &["project", "add", main.to_str().unwrap()]);
    assert!(added.status.success(), "{}", err(&added));
    assert!(
        out(&added).contains("added project `alpha`"),
        "{}",
        out(&added)
    );
    assert!(out(&added).contains("sync-config"), "{}", out(&added));
    let text = config_text(home.path());
    assert!(text.starts_with("[project.alpha]\nmain = "), "{text}");
    config_ok(home.path());
}

#[test]
fn add_keeps_the_rest_of_an_existing_config() {
    let home = common::tempdir();
    let work = common::tempdir();
    let before = "# kept\n[machine]\nname = \"box\"\n\n[project.one]\nmain = \"/nowhere/one\"\nenabled = false\n";
    std::fs::write(home.path().join("config.toml"), before).unwrap();
    let main = repo(work.path(), "beta");
    let added = headwork(
        home.path(),
        &["project", "add", main.to_str().unwrap(), "--name", "second"],
    );
    assert!(added.status.success(), "{}", err(&added));
    let text = config_text(home.path());
    assert!(text.starts_with(before), "{text}");
    assert!(text.contains("\n\n[project.second]\nmain = "), "{text}");
    config_ok(home.path());
}

#[test]
fn add_refuses_a_duplicate_name_and_a_duplicate_path() {
    let home = common::tempdir();
    let work = common::tempdir();
    let first = repo(work.path(), "first");
    let second = repo(work.path(), "second");
    assert!(
        headwork(home.path(), &["project", "add", first.to_str().unwrap()])
            .status
            .success()
    );
    let before = config_text(home.path());

    let same_name = headwork(
        home.path(),
        &[
            "project",
            "add",
            second.to_str().unwrap(),
            "--name",
            "first",
        ],
    );
    assert!(!same_name.status.success());
    assert!(
        err(&same_name).contains("already exists"),
        "{}",
        err(&same_name)
    );

    let same_path = headwork(
        home.path(),
        &["project", "add", first.to_str().unwrap(), "--name", "other"],
    );
    assert!(!same_path.status.success());
    assert!(
        err(&same_path).contains("already registered"),
        "{}",
        err(&same_path)
    );
    assert_eq!(config_text(home.path()), before);
    config_ok(home.path());
}

#[test]
fn add_refuses_a_worktree_of_a_known_project() {
    let home = common::tempdir();
    let work = common::tempdir();
    let main = repo(work.path(), "main-repo");
    assert!(
        headwork(home.path(), &["project", "add", main.to_str().unwrap()])
            .status
            .success()
    );
    let worktree = work.path().join("main-repo-task");
    common::git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            worktree.to_str().unwrap(),
            "-b",
            "task",
        ],
    );
    let refused = headwork(
        home.path(),
        &[
            "project",
            "add",
            worktree.to_str().unwrap(),
            "--name",
            "task",
        ],
    );
    assert!(!refused.status.success());
    assert!(
        err(&refused).contains("worktree of project `main-repo`"),
        "{}",
        err(&refused)
    );
    config_ok(home.path());
}

#[test]
fn add_refuses_a_folder_that_is_not_a_repository() {
    let home = common::tempdir();
    let work = common::tempdir();
    let plain = work.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let refused = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(["project", "add", plain.to_str().unwrap()])
        .env("HEADWORK_HOME", home.path())
        .env("GIT_CEILING_DIRECTORIES", work.path())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        err(&refused).contains("not inside a git repository"),
        "{}",
        err(&refused)
    );
    assert!(!home.path().join("config.toml").exists());
}

#[test]
fn remove_drops_only_that_table_and_list_shows_the_rest() {
    let home = common::tempdir();
    let work = common::tempdir();
    let one = repo(work.path(), "one");
    let two = repo(work.path(), "two");
    assert!(
        headwork(home.path(), &["project", "add", one.to_str().unwrap()])
            .status
            .success()
    );
    assert!(
        headwork(home.path(), &["project", "add", two.to_str().unwrap()])
            .status
            .success()
    );

    let listed = headwork(home.path(), &["project", "list"]);
    assert!(listed.status.success(), "{}", err(&listed));
    let text = out(&listed);
    assert!(text.lines().any(|line| line.starts_with("one\t")), "{text}");
    assert!(text.lines().any(|line| line.starts_with("two\t")), "{text}");
    assert!(text.contains("worktree_path"), "{text}");

    let removed = headwork(home.path(), &["project", "remove", "one"]);
    assert!(removed.status.success(), "{}", err(&removed));
    let after = config_text(home.path());
    assert!(!after.contains("project.one"), "{after}");
    assert!(after.contains("[project.two]"), "{after}");
    config_ok(home.path());

    let json = headwork(home.path(), &["project", "list", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&out(&json)).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 1);

    let unknown = headwork(home.path(), &["project", "remove", "one"]);
    assert!(!unknown.status.success());
    assert!(
        err(&unknown).contains("no project named `one`"),
        "{}",
        err(&unknown)
    );
}
