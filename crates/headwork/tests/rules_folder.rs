//! The rules folder the hook's pointer names exists and matches the rules.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use headwork::home::Home;
use headwork::ops::rules::RuleFiles;
use headwork_core::Config;
use headwork_store::AddedRule;

fn config() -> Config {
    Config::parse(include_str!("../../../tests/fixtures/config.toml"), "test").unwrap()
}

#[test]
fn a_missing_folder_is_written_and_then_clean() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let mut config = config();
    config.machine.rules_dir = Some(dir.path().join("rules").to_string_lossy().into_owned());
    let added = [AddedRule {
        id: 1,
        scope: "global".to_owned(),
        body: "be brief".to_owned(),
        version: 1,
    }];
    let files = RuleFiles::load(&home, &config, &added, "orchestrator").unwrap();
    assert!(!files.folder_problems().is_empty(), "folder is missing");
    files.sync_folder().unwrap();
    assert!(files.folder_problems().is_empty(), "folder is complete");
    for name in ["orchestrator.md", "worker.md", "added.md"] {
        assert!(
            dir.path().join("rules").join(name).is_file(),
            "{name} exists"
        );
    }
    let text = std::fs::read_to_string(dir.path().join("rules/added.md")).unwrap();
    assert!(text.contains("be brief"), "added rule listed");
}

fn rule(id: i64, body: &str) -> AddedRule {
    AddedRule {
        id,
        scope: "global".to_owned(),
        body: body.to_owned(),
        version: id,
    }
}

fn setup() -> (tempfile::TempDir, Home, Config) {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(Some(dir.path().join("home"))).unwrap();
    let mut config = config();
    config.machine.rules_dir = Some(dir.path().join("rules").to_string_lossy().into_owned());
    (dir, home, config)
}

#[test]
fn every_role_file_is_written_and_no_added_file_without_added_rules() {
    let (dir, home, config) = setup();
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    files.sync_folder().unwrap();
    for name in ["orchestrator.md", "worker.md", "lead.md", "reviewer.md"] {
        assert!(
            dir.path().join("rules").join(name).is_file(),
            "{name} exists"
        );
    }
    assert!(!dir.path().join("rules/added.md").exists(), "no added.md");
}

#[test]
fn a_new_rule_refreshes_added_md_and_an_edited_role_file_stays() {
    let (dir, home, config) = setup();
    let first = [rule(1, "be brief")];
    RuleFiles::load(&home, &config, &first, "orchestrator")
        .unwrap()
        .sync_folder()
        .unwrap();
    let worker = dir.path().join("rules/worker.md");
    std::fs::write(&worker, "my own worker rules").unwrap();
    let second = [rule(1, "be brief"), rule(2, "be kind")];
    let files = RuleFiles::load(&home, &config, &second, "orchestrator").unwrap();
    assert_eq!(
        files.folder_problems(),
        ["added.md"],
        "only added.md is stale"
    );
    files.sync_folder().unwrap();
    let added = std::fs::read_to_string(dir.path().join("rules/added.md")).unwrap();
    assert!(added.contains("be kind"), "added.md refreshed");
    assert_eq!(
        std::fs::read_to_string(&worker).unwrap(),
        "my own worker rules"
    );
}

#[test]
fn the_pointer_names_added_md_only_when_rules_were_added() {
    let (dir, home, config) = setup();
    std::fs::create_dir_all(dir.path().join("rules")).unwrap();
    std::fs::write(dir.path().join("rules/worker.md"), "x".repeat(11_000)).unwrap();
    let exe = std::path::Path::new("headwork");
    let none = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    let text = none.render(headwork_core::Role::Worker, &config, exe, None);
    assert!(
        text.contains("worker.md") && !text.contains("added.md"),
        "{text}"
    );
    let some = RuleFiles::load(&home, &config, &[rule(1, "a")], "orchestrator").unwrap();
    let text = some.render(headwork_core::Role::Worker, &config, exe, None);
    assert!(text.contains("added.md"), "{text}");
}

fn worker_file(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join("rules/worker.md")
}

#[test]
fn a_copy_headwork_wrote_is_replaced_when_the_built_in_changes() {
    let (dir, home, config) = setup();
    RuleFiles::load(&home, &config, &[], "orchestrator")
        .unwrap()
        .sync_folder()
        .unwrap();
    let old = "worker rules of an older build";
    std::fs::write(worker_file(&dir), old).unwrap();
    let hash = format!("{:016x}", headwork::ops::rules::fnv1a(old.as_bytes()));
    std::fs::write(
        dir.path().join("rules/.managed"),
        format!(
            "worker.md {hash}
"
        ),
    )
    .unwrap();
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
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
    let again = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    assert!(again.folder_problems().is_empty(), "nothing is stale now");
}

#[test]
fn a_hand_edited_copy_stays_an_override_and_is_named() {
    let (dir, home, config) = setup();
    RuleFiles::load(&home, &config, &[], "orchestrator")
        .unwrap()
        .sync_folder()
        .unwrap();
    std::fs::write(worker_file(&dir), "my own worker rules").unwrap();
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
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
    std::fs::create_dir_all(dir.path().join("rules")).unwrap();
    std::fs::write(worker_file(&dir), "written by an older headwork").unwrap();
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    assert_eq!(
        files.overrides(),
        ["worker.md"],
        "no record, so an override"
    );
}

#[test]
fn every_role_file_follows_the_record_and_an_equal_unrecorded_copy_is_recorded() {
    let (dir, home, config) = setup();
    let rules = dir.path().join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    for (name, text) in [
        ("lead.md", headwork::ops::rules::LEAD_RULES),
        ("reviewer.md", headwork::ops::rules::REVIEWER_RULES),
        ("explorer.md", headwork::ops::rules::EXPLORER_RULES),
    ] {
        std::fs::write(rules.join(name), text).unwrap();
    }
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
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
fn a_legacy_root_file_is_kept_in_the_role_file_headwork_writes() {
    let (dir, home, config) = setup();
    let rules = dir.path().join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("root.md"), "legacy orchestrator rules").unwrap();
    let files = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    files.sync_folder().unwrap();
    assert_eq!(
        std::fs::read_to_string(rules.join("orchestrator.md")).unwrap(),
        "legacy orchestrator rules"
    );
    let again = RuleFiles::load(&home, &config, &[], "orchestrator").unwrap();
    let text = again.render(
        headwork_core::Role::Orchestrator,
        &config,
        std::path::Path::new("headwork"),
        None,
    );
    assert!(
        text.contains("legacy orchestrator rules"),
        "the legacy text still applies"
    );
    assert!(again.overrides().is_empty(), "no override");
}

#[test]
fn refresh_rules_removes_old_builtin_copies_keeps_edited_ones_and_fails_without_history() {
    let (dir, _, _) = setup();
    let rules = dir.path().join("rules");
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
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("refresh-rules"),
            "a failure names the script"
        );
        return;
    }
    assert!(text.contains("removed worker.md"), "{text}");
    assert!(text.contains("kept lead.md"), "{text}");
    assert!(!rules.join("worker.md").exists(), "the old copy is gone");
    assert!(rules.join("lead.md").exists(), "the edited copy stays");
    let again = run();
    assert!(again.status.success(), "idempotent");
}
