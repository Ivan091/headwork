//! The fixed cases under `evals/cases/`, each played by `headwork eval run` with the fake claude in a checkout of its own,
//! so the gate runs headwork's lifecycle end to end. Each aims at one mechanism, so a failure names it.
//!
//! It has no harness: this program is the fake claude too ([`eval_common`]).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;
mod eval_common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use headwork_adapters::spawn::Logged as _;

/// Every case, each the name of its folder and of its test.
const CASES: [&str; 8] = [
    "ambiguous",
    "bug-fix",
    "ci-retry",
    "crash",
    "epic",
    "greenfield",
    "overlap",
    "review-comment",
];

/// The folder of this checkout that holds the cases.
fn cases() -> PathBuf {
    let package = std::env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(|| env!("CARGO_MANIFEST_DIR").into(), PathBuf::from);
    package.join("../../evals/cases")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn every_case_folder_is_listed() {
    let folders: BTreeSet<String> = std::fs::read_dir(cases())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(folders, CASES.map(str::to_owned).into(), "evals/cases");
}

fn every_sheet_ends_by_marking_an_unlisted_ask() {
    for case in CASES {
        let sheet: toml::Table = toml::from_str(
            &std::fs::read_to_string(cases().join(case).join("answers.toml")).unwrap(),
        )
        .unwrap();
        let last = sheet["answer"].as_array().unwrap().last().unwrap();
        assert_eq!(last["question"].as_str(), Some(""), "{case}");
        assert_eq!(last["unexpected"].as_bool(), Some(true), "{case}");
    }
}

fn every_hidden_test_fails_on_its_seed() {
    for case in CASES {
        let folder = cases().join(case);
        let spec: toml::Table =
            toml::from_str(&std::fs::read_to_string(folder.join("case.toml")).unwrap()).unwrap();
        let argv: Vec<&str> = spec["check"]
            .as_array()
            .unwrap()
            .iter()
            .map(|word| word.as_str().unwrap())
            .collect();
        let dir = common::tempdir();
        common::new_repo(dir.path());
        copy_tree(&folder.join("seed"), dir.path());
        copy_tree(&folder.join("hidden"), dir.path());
        let output = Command::new(argv[0])
            .args(&argv[1..])
            .current_dir(dir.path())
            .output_logged()
            .unwrap();
        assert!(!output.status.success(), "{case}: passes before any work");
    }
}

/// Runs headwork with `args` against the eval home `home`.
fn headwork(checkout: &Path, home: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .args(args)
        .current_dir(checkout)
        .env_remove("HEADWORK_SESSION")
        .env_remove("HEADWORK_ROLE")
        .env("HEADWORK_HOME", home)
        .output_logged()
        .unwrap()
}

/// What the eval home `home` records of a failed run: its items and its last events, so a failure on a CI runner says
/// what held it up.
fn story(checkout: &Path, home: &str) -> String {
    let asked: [&[&str]; 2] = [
        &["backlog", "list", "--json", "--status", "all"],
        &["log", "--json", "--limit", "300"],
    ];
    asked
        .iter()
        .map(|args| {
            let output = headwork(checkout, home, args);
            format!(
                "headwork {}:\n{}{}",
                args.join(" "),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn passes(case: &str) {
    let dir = common::tempdir();
    common::new_repo(dir.path());
    copy_tree(
        &cases().join(case),
        &dir.path().join("evals/cases").join(case),
    );
    std::fs::create_dir(dir.path().join("claude-config")).unwrap();
    let output = eval_common::eval_run(dir.path(), &["--cases", case, "--json"]);
    let (found, said) = eval_common::report(dir.path(), case, &output);
    let home = found["runs"][0]["home"].as_str().unwrap();
    assert_eq!(
        found["runs"][0]["passed"],
        true,
        "{said}\n{}",
        story(dir.path(), home)
    );
    assert!(output.status.success(), "{said}");
    if case == "overlap" {
        let conflicts = found["runs"][0]["conflicts"].as_array().unwrap();
        assert!(!conflicts.is_empty(), "the script causes one: {said}");
        let shown = headwork(dir.path(), home, &["backlog", "show", "2", "--json"]);
        let item: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
        let brief = item["brief"].as_str().unwrap_or_default();
        assert!(brief.contains("Add the line `beta`"), "{item}");
    }
}

fn main() -> ExitCode {
    let runs = CASES.map(|case| (case, move || passes(case)));
    let mut tests: Vec<(&str, &(dyn Fn() + Sync))> = vec![
        ("every_case_folder_is_listed", &every_case_folder_is_listed),
        (
            "every_sheet_ends_by_marking_an_unlisted_ask",
            &every_sheet_ends_by_marking_an_unlisted_ask,
        ),
        (
            "every_hidden_test_fails_on_its_seed",
            &every_hidden_test_fails_on_its_seed,
        ),
    ];
    for (case, run) in &runs {
        tests.push((case, run));
    }
    eval_common::main(&tests)
}
