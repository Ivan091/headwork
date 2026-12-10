//! Only the installed headwork migrates the default home's store (the decision file `installed-only-migrates` in `docs/decisions/`).
//!
//! The user's folder is a temporary one, so its `.headwork` is the default home and its `.local/bin` holds the installed
//! program; `HEADWORK_REFUSE_IN_SCRATCH` makes the home count although it sits under `target/tmp`.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork_store::MIGRATIONS;

fn old_store(path: &Path, version: usize) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    for sql in &MIGRATIONS[..version] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(version).unwrap())
        .unwrap();
}

fn user_version(path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn run(program: &Path, user: &Path, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .env("USERPROFILE", user)
        .env("HOME", user)
        .env_remove(headwork::home::HOME_VAR)
        .env(headwork::home::REFUSE_IN_SCRATCH_VAR, "1")
        .env(headwork::home::CLAUDE_JSON_VAR, user.join(".claude.json"))
        .env(headwork::home::CLAUDE_DIR_VAR, user.join(".claude"))
        .output()
        .unwrap()
}

fn behind(user: &Path) -> PathBuf {
    let home = user.join(".headwork");
    std::fs::create_dir_all(&home).unwrap();
    let store = home.join("state.db");
    old_store(&store, MIGRATIONS.len() - 1);
    write_config(&home);
    store
}

#[test]
fn a_build_that_is_not_installed_is_refused_the_default_homes_store() {
    let user = common::tempdir();
    let store = behind(user.path());
    let before = std::fs::read(&store).unwrap();
    let output = run(
        Path::new(env!("CARGO_BIN_EXE_headwork")),
        user.path(),
        &["board"],
    );
    assert!(!output.status.success(), "board is refused");
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("is not the installed headwork"),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "at schema {} and this build would migrate it to {}",
            MIGRATIONS.len() - 1,
            MIGRATIONS.len()
        )),
        "{message}"
    );
    assert!(message.contains("install this build"), "{message}");
    assert!(message.contains("headwork dev init"), "{message}");
    assert!(
        message.contains(".local"),
        "names the installed copy: {message}"
    );
    assert_eq!(
        user_version(&store),
        i64::try_from(MIGRATIONS.len() - 1).unwrap(),
        "the schema is unchanged"
    );
    assert_eq!(
        std::fs::read(&store).unwrap(),
        before,
        "the file is untouched"
    );
    assert!(
        !store.parent().unwrap().join("backups").exists(),
        "no backup was made"
    );
}

#[test]
fn the_installed_copy_migrates_the_default_homes_store() {
    let user = common::tempdir();
    let store = behind(user.path());
    let bin = user.path().join(".local").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let installed = bin.join(format!("headwork{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_headwork"), &installed).unwrap();
    let output = run(&installed, user.path(), &["board"]);
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        !message.contains("is not the installed headwork"),
        "{message}"
    );
    assert_eq!(
        user_version(&store),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "the installed copy migrated the store: {message}"
    );
}

#[test]
fn a_build_that_is_not_installed_opens_a_store_at_its_schema() {
    let user = common::tempdir();
    let home = user.path().join(".headwork");
    std::fs::create_dir_all(&home).unwrap();
    old_store(&home.join("state.db"), MIGRATIONS.len());
    write_config(&home);
    let output = run(
        Path::new(env!("CARGO_BIN_EXE_headwork")),
        user.path(),
        &["board"],
    );
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        !message.contains("is not the installed headwork"),
        "{message}"
    );
}

fn write_config(home: &Path) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::copy(fixture, home.join("config.toml")).unwrap();
}

#[test]
fn no_command_of_a_build_that_is_not_installed_migrates_the_default_homes_store() {
    let user = common::tempdir();
    let store = behind(user.path());
    let before = std::fs::read(&store).unwrap();
    let program = Path::new(env!("CARGO_BIN_EXE_headwork"));
    for args in [
        vec!["status"],
        vec!["log"],
        vec!["digest"],
        vec!["jobs"],
        vec!["backlog", "list"],
        vec!["doctor"],
        vec!["gate", "status"],
        vec!["hook", "session-start"],
        vec!["mcp-missing"],
    ] {
        let _ran = run(program, user.path(), &args);
        assert_eq!(
            std::fs::read(&store).unwrap(),
            before,
            "`headwork {}` left the store alone",
            args.join(" ")
        );
    }
}

#[test]
fn a_build_that_is_not_installed_migrates_a_home_that_is_not_the_default_one() {
    let user = common::tempdir();
    let other = user.path().join("elsewhere");
    std::fs::create_dir_all(&other).unwrap();
    old_store(&other.join("state.db"), MIGRATIONS.len() - 1);
    write_config(&other);
    let output = Command::new(env!("CARGO_BIN_EXE_headwork"))
        .arg("board")
        .env("USERPROFILE", user.path())
        .env("HOME", user.path())
        .env(headwork::home::HOME_VAR, &other)
        .env(headwork::home::REFUSE_IN_SCRATCH_VAR, "1")
        .env(
            headwork::home::CLAUDE_JSON_VAR,
            user.path().join(".claude.json"),
        )
        .env(headwork::home::CLAUDE_DIR_VAR, user.path().join(".claude"))
        .output()
        .unwrap();
    assert_eq!(
        user_version(&other.join("state.db")),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn installing_a_build_into_the_default_folder_migrates_the_store_as_the_installed_copy() {
    let user = common::tempdir();
    let store = behind(user.path());
    let output = run(
        Path::new(env!("CARGO_BIN_EXE_headwork")),
        user.path(),
        &["install"],
    );
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{message}");
    assert_eq!(
        user_version(&store),
        i64::try_from(MIGRATIONS.len()).unwrap(),
        "{message}"
    );
}
