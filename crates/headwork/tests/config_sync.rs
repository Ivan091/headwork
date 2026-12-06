//! `headwork config` against a temporary `HEADWORK_HOME` and a temporary config repository.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use toml::Table;

fn fixture() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    let host = if cfg!(target_os = "macos") {
        "cmux"
    } else {
        "wmux"
    };
    std::fs::read_to_string(path)
        .unwrap()
        .replace("host = \"wmux\"", &format!("host = \"{host}\""))
        .replace(
            "[machine]
",
            "[machine]
notify_ntfy = \"https://ntfy.example/secret-topic\"
backup_dir = \"~/.headwork/backups\"
",
        )
}

fn headwork(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

struct Synced {
    home: tempfile::TempDir,
    repo: tempfile::TempDir,
}

impl Synced {
    fn config(&self) -> PathBuf {
        self.home.path().join("config.toml")
    }

    fn machine_file(&self) -> PathBuf {
        self.repo.path().join("machines/test/headwork.toml")
    }

    fn run(&self, args: &[&str]) -> Output {
        headwork(self.home.path(), args)
    }

    fn commit_repo(&self, message: &str) {
        git(self.repo.path(), &["add", "-A"]);
        git(self.repo.path(), &["commit", "-q", "-m", message]);
    }
}

fn adopted() -> Synced {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    git(repo.path(), &["init", "-q"]);
    let repo_arg = repo.path().to_str().unwrap().to_owned();
    let output = headwork(
        home.path(),
        &[
            "config",
            "adopt",
            "--machine",
            "test",
            "--repo",
            &repo_arg,
            "--write",
            "--machine-in-repo",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let synced = Synced { home, repo };
    synced.commit_repo("adopt");
    synced
}

#[test]
fn every_command_but_adopt_says_the_machine_is_not_synced() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    for args in [
        &["config", "check"][..],
        &["config", "sync", "--no-pull"],
        &["config", "show"],
        &["config", "rollback"],
    ] {
        let output = headwork(home.path(), args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let text = format!("{}{}", stdout(&output), stderr(&output));
        assert!(text.contains("not synced"), "{args:?}: {text}");
    }
}

#[test]
fn adopt_splits_the_config_and_the_split_round_trips() {
    let synced = adopted();
    let shared = std::fs::read_to_string(synced.repo.path().join("headwork/config.toml")).unwrap();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    let local = std::fs::read_to_string(synced.home.path().join("config.local.toml")).unwrap();
    for text in [&shared, &machine, &local] {
        assert!(!text.contains('\r'), "no CR written: {text:?}");
    }
    assert!(shared.contains("[project.me-sim]"), "{shared}");
    assert!(!shared.contains("main = "), "no main in shared: {shared}");
    assert!(
        !shared.contains("secret-topic"),
        "no secret in shared: {shared}"
    );
    assert!(
        machine.contains("main = \"S:/Code/me-sim/me-sim\""),
        "{machine}"
    );
    assert!(machine.contains("host = "), "{machine}");
    assert!(
        !machine.contains("secret-topic"),
        "no secret in machine: {machine}"
    );
    assert!(local.contains("secret-topic"), "{local}");
    let sources = std::fs::read_to_string(synced.home.path().join("sources.toml")).unwrap();
    assert!(sources.contains("machine = \"test\""), "{sources}");
    let check = synced.run(&["config", "check", "--json"]);
    assert!(
        check.status.success(),
        "{}{}",
        stdout(&check),
        stderr(&check)
    );
    let report: serde_json::Value = serde_json::from_str(&stdout(&check)).unwrap();
    assert_eq!(report["ok"], true, "{report}");
}

#[test]
fn adopt_without_write_prints_and_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    let repo_arg = repo.path().to_str().unwrap();
    let output = headwork(
        home.path(),
        &["config", "adopt", "--machine", "test", "--repo", repo_arg],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("nothing written"),
        "{}",
        stdout(&output)
    );
    assert!(
        !home.path().join("sources.toml").exists(),
        "no sources.toml"
    );
    assert!(
        !repo.path().join("headwork").exists(),
        "no repository files"
    );
}

#[test]
fn adopt_refuses_to_overwrite_without_force() {
    let synced = adopted();
    let repo_arg = synced.repo.path().to_str().unwrap().to_owned();
    let args = [
        "config",
        "adopt",
        "--machine",
        "test",
        "--repo",
        &repo_arg,
        "--write",
    ];
    let refused = synced.run(&args);
    assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
    assert!(stderr(&refused).contains("--force"), "{}", stderr(&refused));
    let forced = synced.run(&[&args[..], &["--force"]].concat());
    assert!(forced.status.success(), "{}", stderr(&forced));
}

#[test]
fn sync_writes_the_config_its_previous_copy_and_the_origins() {
    let synced = adopted();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::write(
        synced.machine_file(),
        machine.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-7\"",
        ),
    )
    .unwrap();
    synced.commit_repo("fewer workers");
    let dry = synced.run(&["config", "sync", "--no-pull", "--dry-run"]);
    assert!(dry.status.success(), "{}{}", stdout(&dry), stderr(&dry));
    assert!(
        stdout(&dry).contains("+ backup_dir = \"~/backups-7\""),
        "{}",
        stdout(&dry)
    );
    assert_eq!(
        std::fs::read_to_string(synced.config()).unwrap(),
        before,
        "dry run"
    );
    let output = synced.run(&["config", "sync", "--no-pull"]);
    assert!(
        output.status.success(),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(
        text.contains("- backup_dir = \"~/.headwork/backups\"")
            && text.contains("+ backup_dir = \"~/backups-7\""),
        "{text}"
    );
    let after = std::fs::read_to_string(synced.config()).unwrap();
    assert!(after.contains("backup_dir = \"~/backups-7\""), "{after}");
    let prev = std::fs::read_to_string(synced.home.path().join("config.toml.prev")).unwrap();
    assert_eq!(prev, before, "the previous file is kept");
    let origin: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(synced.home.path().join("config.origin.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(origin["machine"], "test", "{origin}");
    assert_eq!(
        origin["origins"]["machine.backup_dir"], "machine",
        "{origin}"
    );
    assert_eq!(
        origin["origins"]["project.me-sim.deliver"], "shared",
        "{origin}"
    );
    assert!(
        origin["origins"].get("machine.notify_ntfy").is_none(),
        "a retired key leaves no origin: {origin}"
    );
    assert!(
        !after.contains("notify_ntfy"),
        "a retired key is not generated: {after}"
    );
    assert_eq!(origin["commit"].as_str().unwrap().len(), 40, "{origin}");
    assert_eq!(
        origin["written_sha256"].as_str().unwrap().len(),
        64,
        "{origin}"
    );
    let log = stdout(&synced.run(&["log"]));
    assert!(log.contains("config-synced"), "{log}");
}

#[test]
fn a_broken_machine_file_fails_the_sync_and_leaves_the_config_alone() {
    let synced = adopted();
    let before = std::fs::read(synced.config()).unwrap();
    std::fs::write(synced.machine_file(), "[machine\nhost =").unwrap();
    let output = synced.run(&["config", "sync", "--no-pull", "--json"]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["ok"], false, "{report}");
    let message = report["problems"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("headwork.toml"),
        "names the file: {message}"
    );
    assert_eq!(
        std::fs::read(synced.config()).unwrap(),
        before,
        "config.toml is untouched"
    );
    assert!(
        !synced.home.path().join("config.toml.prev").exists(),
        "no previous copy"
    );
    let log = stdout(&synced.run(&["log"]));
    assert!(log.contains("config-sync-failed"), "{log}");
}

#[test]
fn a_secret_in_a_tracked_file_is_refused() {
    let synced = adopted();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::write(
        synced.machine_file(),
        machine.replace(
            "[machine]",
            "[machine]\nnotify_ntfy = \"https://ntfy.example/leak\"",
        ),
    )
    .unwrap();
    let output = synced.run(&["config", "check"]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("machine.notify_ntfy"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn rollback_puts_the_previous_config_back() {
    let synced = adopted();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::write(
        synced.machine_file(),
        machine.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-7\"",
        ),
    )
    .unwrap();
    synced.commit_repo("fewer workers");
    assert!(
        synced
            .run(&["config", "sync", "--no-pull"])
            .status
            .success()
    );
    let rolled = synced.run(&["config", "rollback"]);
    assert!(rolled.status.success(), "{}", stderr(&rolled));
    assert_eq!(
        std::fs::read_to_string(synced.config()).unwrap(),
        before,
        "restored"
    );
    let kept = std::fs::read_to_string(synced.home.path().join("config.toml.rolled-back")).unwrap();
    assert!(kept.contains("backup_dir = \"~/backups-7\""), "{kept}");
    let log = stdout(&synced.run(&["log"]));
    assert!(log.contains("config-rolled-back"), "{log}");
}

#[test]
fn show_origin_lists_each_key_with_its_layer() {
    let synced = adopted();
    assert!(
        synced
            .run(&["config", "sync", "--no-pull"])
            .status
            .success()
    );
    let output = synced.run(&["config", "show", "--origin"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    let line = |key: &str| {
        text.lines()
            .find(|line| line.starts_with(&format!("{key}\t")))
            .unwrap_or_else(|| panic!("no line for {key}: {text}"))
            .split('\t')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(line("project.me-sim.deliver")[1], "shared", "{text}");
    assert_eq!(line("machine.backup_dir")[1], "machine", "{text}");
    assert!(
        !text.contains("machine.notify_ntfy"),
        "a retired key is not shown: {text}"
    );
    assert_eq!(
        line("project.me-sim.deliver")[2],
        "\"scripts/ship.sh\"",
        "{text}"
    );
    let plain = stdout(&synced.run(&["config", "show"]));
    assert!(plain.contains("[project.me-sim]"), "{plain}");
}

#[test]
fn doctor_reports_stale_sources_and_a_hand_edited_config() {
    let synced = adopted();
    assert!(
        synced
            .run(&["config", "sync", "--no-pull"])
            .status
            .success()
    );
    let status = |output: &Output, id: &str| -> String {
        let report: serde_json::Value = serde_json::from_str(&stdout(output)).unwrap();
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["id"] == id)
            .unwrap_or_else(|| panic!("no check {id}: {report}"))["status"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let clean = synced.run(&["doctor", "--json"]);
    assert_eq!(status(&clean, "config-sources"), "ok");
    assert_eq!(status(&clean, "config-stale"), "ok");
    assert_eq!(status(&clean, "config-drift"), "ok");
    assert_eq!(status(&clean, "config-secret"), "ok");
    assert_eq!(status(&clean, "config-host"), "ok");
    let text = std::fs::read_to_string(synced.config()).unwrap();
    std::fs::write(
        synced.config(),
        text.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-9\"",
        ),
    )
    .unwrap();
    let drifted = synced.run(&["doctor", "--json"]);
    assert_eq!(status(&drifted, "config-drift"), "warn");
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::write(
        synced.machine_file(),
        machine.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-8\"",
        ),
    )
    .unwrap();
    synced.commit_repo("more");
    let stale = synced.run(&["doctor", "--json"]);
    assert_eq!(status(&stale, "config-stale"), "warn");
}

#[test]
fn doctor_says_a_hand_written_config_is_not_synced() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    let output = headwork(home.path(), &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    let checks = report["checks"].as_array().unwrap();
    let sources = checks
        .iter()
        .find(|check| check["id"] == "config-sources")
        .unwrap();
    assert_eq!(sources["status"], "ok", "{sources}");
    assert!(
        sources["detail"].as_str().unwrap().contains("not synced"),
        "{sources}"
    );
    assert!(
        checks.iter().all(|check| check["id"] != "config-drift"),
        "{report}"
    );
}

#[test]
fn the_tick_raises_config_drift_and_clears_it_after_a_sync() {
    let synced = adopted();
    assert!(
        synced
            .run(&["config", "sync", "--no-pull"])
            .status
            .success()
    );
    let rules = |output: &Output| -> Vec<String> {
        let report: serde_json::Value = serde_json::from_str(&stdout(output)).unwrap();
        report["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["rule"].as_str().unwrap().to_owned())
            .collect()
    };
    let calm = synced.run(&["tick", "--json"]);
    assert!(calm.status.success(), "{}{}", stdout(&calm), stderr(&calm));
    assert!(
        !rules(&calm).iter().any(|rule| rule.starts_with("config-")),
        "{}",
        stdout(&calm)
    );
    let text = std::fs::read_to_string(synced.config()).unwrap();
    std::fs::write(
        synced.config(),
        text.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-9\"",
        ),
    )
    .unwrap();
    let drifted = synced.run(&["tick", "--json"]);
    assert!(
        rules(&drifted).contains(&"config-drift".to_owned()),
        "{}",
        stdout(&drifted)
    );
    assert!(
        synced
            .run(&["config", "sync", "--no-pull"])
            .status
            .success()
    );
    let healed = synced.run(&["tick", "--json"]);
    assert!(
        !rules(&healed)
            .iter()
            .any(|rule| rule.starts_with("config-")),
        "{}",
        stdout(&healed)
    );
}

#[test]
fn sync_pulls_into_a_dirty_repository() {
    let synced = adopted();
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    let origin_arg = origin.path().to_str().unwrap().to_owned();
    std::fs::write(
        synced.repo.path().join("CLAUDE.md"),
        "wmux block
",
    )
    .unwrap();
    synced.commit_repo("claude");
    git(
        synced.repo.path(),
        &["remote", "add", "origin", &origin_arg],
    );
    git(synced.repo.path(), &["push", "-q", "-u", "origin", "HEAD"]);
    git(synced.repo.path(), &["config", "pull.rebase", "true"]);
    let other = tempfile::tempdir().unwrap();
    git(
        other.path(),
        &["clone", "-q", &origin_arg, other.path().to_str().unwrap()],
    );
    let machine =
        std::fs::read_to_string(other.path().join("machines/test/headwork.toml")).unwrap();
    std::fs::write(
        other.path().join("machines/test/headwork.toml"),
        machine.replace(
            "backup_dir = \"~/.headwork/backups\"",
            "backup_dir = \"~/backups-7\"",
        ),
    )
    .unwrap();
    git(other.path(), &["commit", "-q", "-a", "-m", "raise workers"]);
    git(other.path(), &["push", "-q"]);
    std::fs::write(synced.repo.path().join("CLAUDE.md"), "wmux block edited\n").unwrap();
    let output = synced.run(&["config", "sync"]);
    assert!(
        output.status.success(),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        std::fs::read_to_string(synced.repo.path().join("CLAUDE.md")).unwrap(),
        "wmux block edited\n"
    );
    assert!(
        std::fs::read_to_string(synced.config())
            .unwrap()
            .contains("backup_dir = \"~/backups-7\"")
    );
}

fn with_origin(synced: &Synced) -> (tempfile::TempDir, tempfile::TempDir) {
    std::fs::write(synced.repo.path().join("CLAUDE.md"), "wmux block\n").unwrap();
    synced.commit_repo("claude");
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    let origin_arg = origin.path().to_str().unwrap().to_owned();
    git(
        synced.repo.path(),
        &["remote", "add", "origin", &origin_arg],
    );
    git(synced.repo.path(), &["push", "-q", "-u", "origin", "HEAD"]);
    let other = tempfile::tempdir().unwrap();
    git(
        other.path(),
        &["clone", "-q", &origin_arg, other.path().to_str().unwrap()],
    );
    (origin, other)
}

fn push_from(other: &Path, file: &str, text: &str) {
    std::fs::write(other.join(file), text).unwrap();
    git(other, &["commit", "-q", "-a", "-m", "upstream change"]);
    git(other, &["push", "-q"]);
}

#[test]
fn a_local_edit_the_pull_would_overwrite_fails_the_sync_and_keeps_both() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    push_from(other.path(), "CLAUDE.md", "upstream block\n");
    std::fs::write(synced.repo.path().join("CLAUDE.md"), "wmux block edited\n").unwrap();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let text = format!("{}{}", stdout(&output), stderr(&output));
    assert!(text.contains("merge --ff-only"), "{text}");
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(synced.repo.path().join("CLAUDE.md")).unwrap(),
        "wmux block edited\n"
    );
}

#[test]
fn a_source_that_differs_only_in_line_endings_does_not_stop_the_pull() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    let shared = other.path().join("headwork").join("config.toml");
    let original = std::fs::read_to_string(&shared)
        .unwrap()
        .replace("\r\n", "\n");
    push_from(
        other.path(),
        "headwork/config.toml",
        &format!("{original}\n"),
    );
    let local = synced.repo.path().join("headwork").join("config.toml");
    std::fs::write(&local, original.replace('\n', "\r\n")).unwrap();
    std::fs::write(synced.repo.path().join("CLAUDE.md"), "wmux block edited\n").unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    assert_eq!(
        std::fs::read_to_string(synced.repo.path().join("CLAUDE.md")).unwrap(),
        "wmux block edited\n"
    );
    let pulled = std::fs::read_to_string(&local)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(pulled, format!("{original}\n"));
}

#[test]
fn a_machine_file_with_only_line_ending_changes_is_restored_too() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    let machine = other.path().join("machines/test/headwork.toml");
    let original = std::fs::read_to_string(&machine)
        .unwrap()
        .replace("\r\n", "\n");
    push_from(
        other.path(),
        "machines/test/headwork.toml",
        &format!("{original}\n"),
    );
    std::fs::write(synced.machine_file(), original.replace('\n', "\r\n")).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    let pulled = std::fs::read_to_string(synced.machine_file())
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(pulled, format!("{original}\n"));
}

#[test]
fn a_trailing_newline_edit_is_a_real_edit_and_is_kept() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    let shared = other.path().join("headwork").join("config.toml");
    let original = std::fs::read_to_string(&shared)
        .unwrap()
        .replace("\r\n", "\n");
    push_from(
        other.path(),
        "headwork/config.toml",
        &format!("{original}\n"),
    );
    let local = synced.repo.path().join("headwork").join("config.toml");
    let edited = format!("{original}\n\n");
    std::fs::write(&local, &edited).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(&local).unwrap(), edited);
}

#[test]
fn crlf_sources_build_the_same_config_as_lf_sources() {
    let synced = adopted();
    let first = synced.run(&["config", "sync", "--no-pull"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let lf_config = std::fs::read_to_string(synced.config()).unwrap();
    for file in [
        synced.repo.path().join("headwork/config.toml"),
        synced.machine_file(),
    ] {
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n");
        std::fs::write(&file, text.replace('\n', "\r\n")).unwrap();
    }
    let second = synced.run(&["config", "sync", "--no-pull"]);
    assert!(second.status.success(), "{}", stderr(&second));
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), lf_config);
    let check = synced.run(&["config", "check"]);
    assert!(check.status.success(), "{}", stderr(&check));
}

#[test]
fn a_real_edit_of_a_shared_file_still_fails_the_sync_and_keeps_the_config() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    let shared = other.path().join("headwork").join("config.toml");
    let original = std::fs::read_to_string(&shared)
        .unwrap()
        .replace("\r\n", "\n");
    push_from(
        other.path(),
        "headwork/config.toml",
        &format!("{original}\n"),
    );
    let local = synced.repo.path().join("headwork").join("config.toml");
    let edited = format!("{}\r\nextra = 1\r\n", original.replace('\n', "\r\n"));
    std::fs::write(&local, &edited).unwrap();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), before);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), edited);
}

#[test]
fn a_diverged_branch_fails_the_sync_with_the_merge_error() {
    let synced = adopted();
    let (_origin, other) = with_origin(&synced);
    push_from(other.path(), "CLAUDE.md", "upstream block\n");
    std::fs::write(synced.repo.path().join("CLAUDE.md"), "local block\n").unwrap();
    synced.commit_repo("local");
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(output.status.code(), Some(1));
    let text = format!("{}{}", stdout(&output), stderr(&output));
    assert!(text.contains("fast-forward"), "{text}");
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), before);
}

#[test]
fn a_repository_without_an_upstream_fails_the_sync() {
    let synced = adopted();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    let output = synced.run(&["config", "sync"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), before);
}

fn adopt_args<'a>(machine: &'a str, repo: &'a str, write: bool) -> Vec<&'a str> {
    let mut args = vec!["config", "adopt", "--machine", machine, "--repo", repo];
    if write {
        args.push("--write");
    }
    args
}

#[test]
fn a_second_machine_adopts_against_the_shared_file_already_in_the_repository() {
    let first = adopted();
    let shared_path = first.repo.path().join("headwork/config.toml");
    let shared = std::fs::read_to_string(&shared_path).unwrap();
    let second_home = tempfile::tempdir().unwrap();
    std::fs::write(second_home.path().join("config.toml"), fixture()).unwrap();
    let repo = first.repo.path().to_str().unwrap();

    let preview = headwork(second_home.path(), &adopt_args("second", repo, false));
    assert!(preview.status.success(), "{}", stderr(&preview));
    assert!(
        stdout(&preview).contains("used as it is"),
        "{}",
        stdout(&preview)
    );

    let written = headwork(second_home.path(), &adopt_args("second", repo, true));
    assert!(written.status.success(), "{}", stderr(&written));
    assert_eq!(
        std::fs::read_to_string(&shared_path).unwrap(),
        shared,
        "the shared file is never rewritten"
    );
    assert!(
        !first.repo.path().join("machines/second").exists(),
        "the machine file stays out of the repository"
    );
    assert!(
        second_home.path().join("config.machine.toml").exists(),
        "the machine file is new"
    );
    assert!(second_home.path().join("sources.toml").exists(), "sources");
    let check = headwork(second_home.path(), &["config", "check"]);
    assert!(
        check.status.success(),
        "{}{}",
        stdout(&check),
        stderr(&check)
    );
}

#[test]
fn a_shared_file_that_differs_from_the_machine_is_overridden_in_the_machine_file() {
    let first = adopted();
    let shared_path = first.repo.path().join("headwork/config.toml");
    let shared = std::fs::read_to_string(&shared_path).unwrap();
    std::fs::write(
        &shared_path,
        format!(
            "{}\n[leads]\nenabled = true\n\n[project.elsewhere]\nallowed_repos = [\"x/y\"]\n",
            shared.replace("merge = \"deliver\"", "merge = \"human\"")
        ),
    )
    .unwrap();
    let second_home = tempfile::tempdir().unwrap();
    std::fs::write(second_home.path().join("config.toml"), fixture()).unwrap();
    let repo = first.repo.path().to_str().unwrap();
    let written = headwork(second_home.path(), &adopt_args("second", repo, true));
    assert!(written.status.success(), "{}", stderr(&written));
    let machine = std::fs::read_to_string(second_home.path().join("config.machine.toml")).unwrap();
    assert!(machine.contains("merge = \"deliver\""), "{machine}");
    let unset: Table = toml::from_str(&machine).unwrap();
    let unset: Vec<&str> = unset["unset"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert_eq!(unset, ["leads", "project.elsewhere"], "{machine}");
    let shown = headwork(second_home.path(), &["config", "show"]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    let rebuilt: Table = toml::from_str(&stdout(&shown)).unwrap();
    let live: Table = toml::from_str(&fixture()).unwrap();
    assert_eq!(rebuilt, live, "the merge reproduces the live config");
    let check = headwork(second_home.path(), &["config", "check"]);
    assert!(
        check.status.success(),
        "{}{}",
        stdout(&check),
        stderr(&check)
    );
}

#[test]
fn a_machine_file_already_in_the_repository_is_kept_and_only_the_home_files_are_written() {
    let synced = adopted();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::remove_file(synced.home.path().join("sources.toml")).unwrap();
    std::fs::remove_file(synced.home.path().join("config.local.toml")).unwrap();
    let repo = synced.repo.path().to_str().unwrap();
    let written = synced.run(&adopt_args("test", repo, true));
    assert!(written.status.success(), "{}", stderr(&written));
    assert!(
        stdout(&written).contains("machine file exists"),
        "{}",
        stdout(&written)
    );
    assert_eq!(
        std::fs::read_to_string(synced.machine_file()).unwrap(),
        machine,
        "machine file untouched"
    );
    assert!(synced.home.path().join("sources.toml").exists(), "sources");
    assert!(
        synced.home.path().join("config.local.toml").exists(),
        "local"
    );
}

#[test]
fn adopt_keeps_the_machine_part_on_the_machine_by_default() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    git(repo.path(), &["init", "-q"]);
    let repo_arg = repo.path().to_str().unwrap().to_owned();
    let output = headwork(home.path(), &adopt_args("test", &repo_arg, true));
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        home.path().join("config.machine.toml").exists(),
        "machine part at home"
    );
    assert!(
        !repo.path().join("machines").exists(),
        "nothing machine-specific in the repository"
    );
    assert!(
        repo.path().join("headwork/config.toml").exists(),
        "shared part in the repository"
    );
    let synced = Synced { home, repo };
    let sync = synced.run(&["config", "sync", "--no-pull"]);
    assert!(sync.status.success(), "{}", stderr(&sync));
    let check = synced.run(&["config", "check"]);
    assert!(check.status.success(), "{}", stderr(&check));
}

fn adopted_locally() -> Synced {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.toml"), fixture()).unwrap();
    git(repo.path(), &["init", "-q"]);
    let repo_arg = repo.path().to_str().unwrap().to_owned();
    let output = headwork(home.path(), &adopt_args("test", &repo_arg, true));
    assert!(output.status.success(), "{}", stderr(&output));
    let synced = Synced { home, repo };
    synced.commit_repo("adopt");
    synced
}

impl Synced {
    fn local_machine_file(&self) -> PathBuf {
        self.home.path().join("config.machine.toml")
    }
}

#[test]
fn a_broken_local_machine_file_fails_the_sync_and_a_repaired_one_is_followed() {
    let synced = adopted_locally();
    let good = std::fs::read_to_string(synced.local_machine_file()).unwrap();
    let before = std::fs::read_to_string(synced.config()).unwrap();
    std::fs::write(synced.local_machine_file(), "[machine\nhost =").unwrap();
    let failed = synced.run(&["config", "sync", "--no-pull"]);
    assert_eq!(failed.status.code(), Some(1), "{}", stdout(&failed));
    assert_eq!(std::fs::read_to_string(synced.config()).unwrap(), before);
    std::fs::write(synced.local_machine_file(), good).unwrap();
    let fixed = synced.run(&["config", "sync", "--no-pull"]);
    assert!(fixed.status.success(), "{}", stderr(&fixed));
}

#[test]
fn the_local_machine_file_wins_over_the_repository_one_and_doctor_warns() {
    let synced = adopted();
    std::fs::copy(synced.machine_file(), synced.local_machine_file()).unwrap();
    std::fs::write(synced.machine_file(), "[machine\nhost =").unwrap();
    let check = synced.run(&["config", "check"]);
    assert!(
        check.status.success(),
        "{}{}",
        stdout(&check),
        stderr(&check)
    );
    let doctor = synced.run(&["doctor", "--json"]);
    assert!(
        stdout(&doctor).contains("config-machine-shadow"),
        "{}",
        stdout(&doctor)
    );
}

#[test]
fn a_missing_machine_file_names_both_places_and_the_repository_one_is_then_used() {
    let synced = adopted();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::remove_file(synced.machine_file()).unwrap();
    synced.commit_repo("drop the machine file");
    let missing = synced.run(&["config", "check"]);
    assert_eq!(missing.status.code(), Some(1), "{}", stdout(&missing));
    assert!(
        format!("{}{}", stdout(&missing), stderr(&missing)).contains("config.machine.toml"),
        "{}",
        format!("{}{}", stdout(&missing), stderr(&missing))
    );
    assert!(
        format!("{}{}", stdout(&missing), stderr(&missing)).contains("machines/test/headwork.toml"),
        "{}",
        format!("{}{}", stdout(&missing), stderr(&missing))
    );
    std::fs::create_dir_all(synced.machine_file().parent().unwrap()).unwrap();
    std::fs::write(synced.machine_file(), machine).unwrap();
    let check = synced.run(&["config", "check"]);
    assert!(
        check.status.success(),
        "{}{}",
        stdout(&check),
        stderr(&check)
    );
}

#[test]
fn adopt_into_the_repository_refuses_while_a_local_machine_file_would_hide_it() {
    let synced = adopted_locally();
    let repo = synced.repo.path().to_str().unwrap();
    let mut args = adopt_args("test", repo, true);
    args.extend(["--machine-in-repo", "--force"]);
    let refused = synced.run(&args);
    assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
    assert!(
        stderr(&refused).contains("config.machine.toml"),
        "{}",
        stderr(&refused)
    );
    assert!(
        !synced.repo.path().join("machines").exists(),
        "nothing written to the repository"
    );
    assert!(
        synced.local_machine_file().exists(),
        "the local file is untouched"
    );
}

#[test]
fn a_pull_with_a_local_machine_file_skips_the_eol_restore_and_applies_shared_changes() {
    let synced = adopted_locally();
    let (origin, _) = with_origin(&synced);
    let local = std::fs::read_to_string(synced.local_machine_file()).unwrap();
    std::fs::write(synced.local_machine_file(), local.replace('\n', "\r\n")).unwrap();
    let other = tempfile::tempdir().unwrap();
    git(
        other.path(),
        &[
            "clone",
            "-q",
            origin.path().to_str().unwrap(),
            other.path().to_str().unwrap(),
        ],
    );
    let shared_path = other.path().join("headwork/config.toml");
    let shared = std::fs::read_to_string(&shared_path).unwrap();
    std::fs::write(
        &shared_path,
        shared.replace("merge = \"deliver\"", "merge = \"human\""),
    )
    .unwrap();
    git(other.path(), &["commit", "-q", "-a", "-m", "haiku"]);
    git(other.path(), &["push", "-q"]);
    let output = synced.run(&["config", "sync"]);
    assert!(
        output.status.success(),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    assert!(
        std::fs::read_to_string(synced.config())
            .unwrap()
            .contains("merge = \"human\"")
    );
}

#[test]
fn doctor_accepts_a_local_machine_file_alone_and_names_both_paths_when_neither_exists() {
    let synced = adopted_locally();
    let alone = synced.run(&["doctor", "--json"]);
    assert!(
        !stdout(&alone).contains("config-machine-shadow"),
        "{}",
        stdout(&alone)
    );
    assert!(
        !stdout(&alone).contains("config.machine.toml (nor"),
        "{}",
        stdout(&alone)
    );
    std::fs::remove_file(synced.local_machine_file()).unwrap();
    let none = synced.run(&["doctor", "--json"]);
    let out = stdout(&none);
    assert!(out.contains("config.machine.toml (nor"), "{out}");
    assert!(out.contains("machines/test/headwork.toml"), "{out}");
}

#[test]
fn a_kept_machine_file_that_does_not_reproduce_the_live_config_stops_the_adoption() {
    let synced = adopted();
    let machine = std::fs::read_to_string(synced.machine_file()).unwrap();
    std::fs::write(
        synced.machine_file(),
        machine.replace("push = \"claude\"", "push = \"none\""),
    )
    .unwrap();
    std::fs::remove_file(synced.home.path().join("sources.toml")).unwrap();
    let repo = synced.repo.path().to_str().unwrap();
    let refused = synced.run(&adopt_args("test", repo, true));
    assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
    assert!(
        stderr(&refused).contains("already there do not reproduce"),
        "{}",
        stderr(&refused)
    );
    assert!(
        !synced.home.path().join("sources.toml").exists(),
        "nothing written"
    );
}
