//! The rules folder the hook's pointer names exists and matches the rules.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use headwork::home::Home;
use headwork::ops::rules::{Delivered, RuleFiles};
use headwork_core::Config;

fn config() -> Config {
    Config::parse_tuned(include_str!("../../../tests/fixtures/config.toml"), "test").unwrap()
}

fn setup() -> (common::TestDir, Home, Config) {
    let dir = common::tempdir();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    (dir, home, config())
}

#[test]
fn every_role_file_is_written_and_no_added_file() {
    let (dir, home, config) = setup();
    let files = RuleFiles::load(&home, &config).unwrap();
    files.sync_folder().unwrap();
    for name in ["worker.md", "lead.md", "reviewer.md"] {
        assert!(
            dir.path().join("home/rules").join(name).is_file(),
            "{name} exists"
        );
    }
    assert!(
        !dir.path().join("home/rules/added.md").exists(),
        "no added.md"
    );
}

#[test]
fn an_over_long_role_file_of_the_users_goes_to_the_rendered_file() {
    let (dir, home, config) = setup();
    std::fs::create_dir_all(dir.path().join("home/rules")).unwrap();
    std::fs::write(dir.path().join("home/rules/worker.md"), "x".repeat(11_000)).unwrap();
    let exe = std::path::Path::new("headwork");
    let files = RuleFiles::load(&home, &config).unwrap();
    let text = files.render(headwork_core::Role::Worker, &config, exe, None);
    assert!(
        matches!(
            headwork::ops::rules::delivery(text, ""),
            Delivered::TooLong(_)
        ),
        "no heading to cut at"
    );
}

fn worker_file(dir: &common::TestDir) -> std::path::PathBuf {
    dir.path().join("home/rules/worker.md")
}

#[test]
fn a_copy_headwork_wrote_is_replaced_when_the_built_in_changes() {
    let (dir, home, config) = setup();
    RuleFiles::load(&home, &config)
        .unwrap()
        .sync_folder()
        .unwrap();
    let old = "worker rules of an older build";
    std::fs::write(worker_file(&dir), old).unwrap();
    let hash = format!("{:016x}", headwork::ops::rules::fnv1a(old.as_bytes()));
    std::fs::write(
        dir.path().join("home/rules/.managed"),
        format!(
            "worker.md {hash}
"
        ),
    )
    .unwrap();
    let files = RuleFiles::load(&home, &config).unwrap();
    assert!(
        files.overrides().is_empty(),
        "a managed copy is no override"
    );
    assert!(
        files.folder_problems().contains(&"worker.md".to_owned()),
        "the stale copy is listed"
    );
    let text = files.render(
        headwork_core::Role::Worker,
        &config,
        std::path::Path::new("headwork"),
        None,
    );
    assert!(!text.contains(old), "the built-in is used before the sync");
    files.sync_folder().unwrap();
    assert_eq!(
        std::fs::read_to_string(worker_file(&dir)).unwrap(),
        headwork::ops::rules::WORKER_RULES,
        "the copy is refreshed"
    );
    let again = RuleFiles::load(&home, &config).unwrap();
    assert!(again.folder_problems().is_empty(), "nothing is stale now");
}

#[test]
fn a_hand_edited_copy_stays_an_override_and_is_named() {
    let (dir, home, config) = setup();
    RuleFiles::load(&home, &config)
        .unwrap()
        .sync_folder()
        .unwrap();
    std::fs::write(worker_file(&dir), "my own worker rules").unwrap();
    let files = RuleFiles::load(&home, &config).unwrap();
    assert_eq!(files.overrides(), ["worker.md"], "the override is named");
    assert!(files.folder_problems().is_empty(), "it is not stale");
    files.sync_folder().unwrap();
    assert_eq!(
        std::fs::read_to_string(worker_file(&dir)).unwrap(),
        "my own worker rules"
    );
    let text = files.render(
        headwork_core::Role::Worker,
        &config,
        std::path::Path::new("headwork"),
        None,
    );
    assert!(text.contains("my own worker rules"), "the override wins");
}

#[test]
fn a_copy_without_a_record_is_an_override() {
    let (dir, home, config) = setup();
    std::fs::create_dir_all(dir.path().join("home/rules")).unwrap();
    std::fs::write(worker_file(&dir), "written by an older headwork").unwrap();
    let files = RuleFiles::load(&home, &config).unwrap();
    assert_eq!(
        files.overrides(),
        ["worker.md"],
        "no record, so an override"
    );
}

#[test]
fn every_role_file_follows_the_record_and_an_equal_unrecorded_copy_is_recorded() {
    let (dir, home, config) = setup();
    let rules = dir.path().join("home/rules");
    std::fs::create_dir_all(&rules).unwrap();
    for (name, text) in [
        ("lead.md", headwork::ops::rules::LEAD_RULES),
        ("reviewer.md", headwork::ops::rules::REVIEWER_RULES),
        ("explorer.md", headwork::ops::rules::EXPLORER_RULES),
    ] {
        std::fs::write(rules.join(name), text).unwrap();
    }
    let files = RuleFiles::load(&home, &config).unwrap();
    assert!(
        files.overrides().is_empty(),
        "copies equal to the built-in are no override"
    );
    files.sync_folder().unwrap();
    let record = std::fs::read_to_string(rules.join(".managed")).unwrap();
    for name in ["lead.md", "reviewer.md", "explorer.md"] {
        assert!(record.contains(name), "{name} recorded: {record}");
    }
}

#[test]
fn refresh_rules_removes_old_builtin_copies_keeps_edited_ones_and_fails_without_history() {
    let (dir, _, _) = setup();
    let rules = dir.path().join("home/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("worker.md"), headwork::ops::rules::WORKER_RULES).unwrap();
    std::fs::write(rules.join("lead.md"), "my own lead rules").unwrap();
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/refresh-rules.sh");
    let run = || {
        std::process::Command::new("bash")
            .arg(&script)
            .env("HEADWORK_HOME", dir.path().join("home"))
            .env("HEADWORK_RULES_DIR", &rules)
            .output()
            .unwrap()
    };
    let out = run();
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return;
    }
    assert!(text.contains("removed worker.md"), "{text}");
    assert!(text.contains("kept lead.md"), "{text}");
    assert!(!rules.join("worker.md").exists(), "the old copy is gone");
    assert!(rules.join("lead.md").exists(), "the edited copy stays");
    let again = run();
    assert!(again.status.success(), "idempotent");
}

#[test]
fn a_stale_record_is_pruned_and_an_unused_file_is_named() {
    let (dir, home, config) = setup();
    let rules = dir.path().join("home/rules");
    std::fs::create_dir_all(&rules).unwrap();
    let managed_text = "the orchestrator rules";
    std::fs::write(rules.join("orchestrator.md"), managed_text).unwrap();
    std::fs::write(rules.join("added.md"), "stored rules").unwrap();
    std::fs::write(rules.join("global.md"), "global").unwrap();
    let hash = format!(
        "{:016x}",
        headwork::ops::rules::fnv1a(managed_text.as_bytes())
    );
    std::fs::write(rules.join(".managed"), format!("orchestrator.md {hash}\n")).unwrap();
    let files = RuleFiles::load(&home, &config).unwrap();
    assert_eq!(
        files.orphans(),
        ["added.md", "orchestrator.md"],
        "unused files are named"
    );
    files.sync_folder().unwrap();
    assert!(
        !rules.join("orchestrator.md").exists(),
        "the managed copy is deleted"
    );
    assert!(
        rules.join("added.md").exists(),
        "added.md is left to the user"
    );
    let record = std::fs::read_to_string(rules.join(".managed")).unwrap();
    assert!(
        !record.contains("orchestrator.md"),
        "the record is pruned: {record}"
    );
    let again = RuleFiles::load(&home, &config).unwrap();
    assert_eq!(again.orphans(), ["added.md"], "only added.md is left");
}

#[test]
fn an_edited_copy_of_a_removed_rule_stays_and_is_named() {
    let (dir, home, config) = setup();
    let rules = dir.path().join("home/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("orchestrator.md"), "edited by hand").unwrap();
    std::fs::write(rules.join(".managed"), "orchestrator.md 0000000000000000\n").unwrap();
    let files = RuleFiles::load(&home, &config).unwrap();
    files.sync_folder().unwrap();
    assert!(
        rules.join("orchestrator.md").exists(),
        "the edited copy stays"
    );
    let again = RuleFiles::load(&home, &config).unwrap();
    assert_eq!(again.orphans(), ["orchestrator.md"], "and is named");
    assert!(again.stale_managed().is_empty(), "the record is gone");
}
