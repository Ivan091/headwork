//! `headwork snapshot` over a temporary home: the default path, `--out` as a file and as a folder, `--stdout`.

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
        .env("HEADWORK_HOME", home)
        .env("HEADWORK_CLAUDE_JSON", home.join(".claude.json"))
        .env("HEADWORK_CLAUDE_DIR", home.join(".claude"))
        .output()
        .unwrap()
}

fn home_with_fixture() -> tempfile::TempDir {
    let home = common::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
    std::fs::copy(fixture, home.path().join("config.toml")).unwrap();
    home
}

fn ok(home: &Path, args: &[&str]) -> String {
    let output = headwork(home, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_default_path_is_a_stamped_file_in_the_snapshots_folder() {
    let home = home_with_fixture();
    let said = ok(home.path(), &["snapshot", "--json"]);
    let reply: serde_json::Value = serde_json::from_str(&said).unwrap();
    let path = Path::new(reply["path"].as_str().unwrap());
    assert_eq!(path.parent().unwrap(), home.path().join("snapshots"));
    assert_eq!(path.extension().unwrap(), "md");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.starts_with("# headwork snapshot"), "{text}");
    assert_eq!(
        reply["bytes"].as_u64().unwrap(),
        u64::try_from(text.len()).unwrap()
    );
}

#[test]
fn out_takes_a_file_or_a_folder() {
    let home = home_with_fixture();
    let out = common::tempdir().unwrap();
    let file = out.path().join("deep").join("board.md");
    ok(home.path(), &["snapshot", "--out", file.to_str().unwrap()]);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("## Backlog")
    );
    ok(
        home.path(),
        &["snapshot", "--out", out.path().to_str().unwrap()],
    );
    let stamped: Vec<_> = std::fs::read_dir(out.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().ends_with(".md"))
        .collect();
    assert_eq!(stamped.len(), 1, "{stamped:?}");
    assert!(!home.path().join("snapshots").exists());
}

#[test]
fn stdout_prints_the_markdown_and_writes_no_file() {
    let home = home_with_fixture();
    let text = ok(home.path(), &["snapshot", "--stdout"]);
    assert!(text.contains("## Needs you"), "{text}");
    assert!(text.contains("## Recently done or cancelled"), "{text}");
    assert!(!home.path().join("snapshots").exists());
}
