//! `headwork eval run` end to end: a case played by the fake claude over a fresh eval home, scored, and a planted
//! regression against a baseline.
//!
//! It has no harness: this program is the fake claude too ([`eval_common`]).

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;
mod eval_common;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context as _;
use eval_common::{eval_run, headwork};
use headwork::ops::eval::{ReleaseRun, Report, Tier, baseline};
use headwork::ops::update::sha256_file;
use headwork_adapters::release::{Asset, FakeReleases, ReleaseInfo, SUMS_NAME};
use headwork_adapters::spawn::Logged as _;
use headwork_core::update::Version;
use serde_json::{Value, json};

const PASSES: &str = "a_trivial_case_passes_and_saves_a_baseline";
const REGRESSES: &str = "a_lost_session_is_a_regression_against_the_baseline";
const FAILS: &str = "a_case_that_cannot_be_played_and_a_failing_hidden_test_fail_the_suite";
const MARKS: &str = "a_failed_step_marks_the_run_even_when_a_later_session_makes_good";
const KILLS: &str = "the_runner_ends_the_session_after_its_first_commit";
const REDS: &str = "the_runner_fails_the_first_ci_run";
const MISSES: &str = "a_fault_that_never_happened_marks_the_run";
const STORES: &str = "a_release_is_fetched_played_and_stored_as_its_baseline";
const REFUSES: &str = "a_release_that_cannot_be_played_is_refused_before_any_run";
const SUSPECT: &str = "a_suspect_run_of_a_release_keeps_the_stored_baseline";
const DROPS: &str = "a_baseline_that_would_drop_a_case_is_refused_before_anything_is_played";

/// The file name of the test releases' program; real releases have none for the system the pull request gate runs on.
const ASSET: &str = if cfg!(windows) {
    "headwork-test.exe"
} else {
    "headwork-test"
};

/// A release of the test's own, its program the bytes of `program`; `hashed` is what `SHA256SUMS` says it is.
fn publish(releases: &FakeReleases, tag: &str, program: &Path, hashed: &Path) {
    let file = |name: &str| Asset {
        name: name.to_owned(),
        url: format!("fake:{tag}/{name}"),
    };
    let sums = format!("{}  {ASSET}\n", sha256_file(hashed).unwrap());
    let files = vec![
        (file(ASSET).url, std::fs::read(program).unwrap()),
        (file(SUMS_NAME).url, sums.into_bytes()),
    ];
    releases.publish(
        ReleaseInfo {
            tag: tag.to_owned(),
            published_at: String::new(),
            assets: vec![file(ASSET), file(SUMS_NAME)],
        },
        files,
    );
}

/// `eval baseline` of the release `tag` in the fake tier, keeping what it stores in `<checkout>/home`.
fn baseline_of(
    checkout: &Path,
    releases: &FakeReleases,
    tag: &str,
) -> anyhow::Result<(Report, PathBuf)> {
    baseline(
        checkout,
        &ReleaseRun {
            releases,
            repo: "owner/headwork",
            asset: ASSET,
            home: &checkout.join("home"),
            tag: Version::from_tag(tag).context("a release tag")?,
            cases: Vec::new(),
            runs: 1,
            tier: Tier::Fake,
            fake_claude: Some(std::env::current_exe()?),
        },
        &mut Vec::new(),
    )
}

fn a_release_is_fetched_played_and_stored() {
    let dir = checkout(None);
    let releases = FakeReleases::new();
    let program = Path::new(eval_common::HEADWORK);
    publish(&releases, "v2027.01.05.1", program, program);
    let (found, stored) = baseline_of(dir.path(), &releases, "v2027.01.05.1").unwrap();
    assert!(found.ok(), "{}", found.markdown());
    let home = dir.path().join("home");
    assert_eq!(
        stored,
        home.join("eval-baselines/v2027.01.05.1.json"),
        "stored under the tag"
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&stored).unwrap()).unwrap();
    assert_eq!(kept["headwork"], found.versions.headwork, "{kept}");
    assert_eq!(kept["claude"], "fake", "{kept}");
    assert_eq!(kept["cases"]["greet"]["passed"]["min"], 1.0, "{kept}");
    assert!(
        home.join("eval-releases/v2027.01.05.1")
            .join(ASSET)
            .is_file(),
        "downloaded apart"
    );
    assert!(!home.join("updates").exists(), "the updater is not touched");
    let (_, replaced) = baseline_of(dir.path(), &releases, "v2027.01.05.1").unwrap();
    assert_eq!(replaced, stored, "the same cases replace it");
}

fn a_suspect_run_keeps_the_stored_baseline() {
    let dir = checkout(None);
    let releases = FakeReleases::new();
    let program = Path::new(eval_common::HEADWORK);
    publish(&releases, "v2027.01.05.1", program, program);
    let (_, stored) = baseline_of(dir.path(), &releases, "v2027.01.05.1").unwrap();
    let good = std::fs::read_to_string(&stored).unwrap();
    broken_case(&dir.path().join("evals/cases"));
    let refused = baseline_of(dir.path(), &releases, "v2027.01.05.1").unwrap_err();
    let refused = format!("{refused:#}");
    assert_eq!(std::fs::read_to_string(&stored).unwrap(), good, "it stays");
    let rejected = stored.with_extension("rejected.json");
    for part in [
        "broken run 1 could not be played",
        "v2027.01.05.1.rejected.json",
        "to accept them",
    ] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    assert!(
        !refused.contains("greet run"),
        "only the suspect: {refused}"
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(rejected).unwrap()).unwrap();
    assert_eq!(kept["report"]["runs"][0]["ended"], "error", "{kept}");
    assert_eq!(kept["cases"]["greet"]["passed"]["min"], 1.0, "{kept}");
}

fn a_baseline_that_would_drop_a_case_is_refused_before_anything_is_played() {
    let dir = checkout(None);
    let releases = FakeReleases::new();
    let program = Path::new(eval_common::HEADWORK);
    publish(&releases, "v2027.01.05.1", program, program);
    let folder = dir.path().join("home/eval-baselines");
    std::fs::create_dir_all(&folder).unwrap();
    let held = json!({
        "headwork": "earlier", "claude": "fake", "models": [], "config_hash": "",
        "cases": { "greet": {}, "gone": {} },
    })
    .to_string();
    std::fs::write(folder.join("v2027.01.05.1.json"), &held).unwrap();
    let refused = baseline_of(dir.path(), &releases, "v2027.01.05.1").unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("would drop (gone)"), "{refused}");
    assert!(!dir.path().join("target").exists(), "nothing was run");
    assert!(
        !dir.path().join("home/eval-releases").exists(),
        "nothing was fetched"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("v2027.01.05.1.json")).unwrap(),
        held,
        "kept"
    );
}

fn a_release_that_cannot_be_played_is_refused() {
    let dir = checkout(None);
    let releases = FakeReleases::new();
    let old = std::env::current_exe().unwrap();
    let program = Path::new(eval_common::HEADWORK);
    publish(&releases, "v2026.12.26.2", &old, &old);
    publish(&releases, "v2027.01.05.1", program, &old);
    for (tag, why) in [
        ("v2026.12.26.2", "has no live eval support"),
        ("v2027.01.05.1", "SHA-256"),
        ("v2027.01.06.1", "no such release"),
    ] {
        let refused = baseline_of(dir.path(), &releases, tag).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains(why), "{tag}: {refused}");
    }
    assert!(!dir.path().join("target").exists(), "nothing was run");
    assert!(
        !dir.path().join("home/eval-baselines").exists(),
        "nothing stored"
    );
}

/// A first session that dies without a word, as a session killed does.
const CRASH: &str = r#"{ do = "crash" }"#;

/// A first session whose step goes another way than the script says.
const FAILED_STEP: &str =
    r#"{ do = "run", argv = ["git", "rev-parse", "--verify", "no-such-branch"] }"#;

/// What a session does to finish the case's ticket.
const WORK: &str = r#"
    { do = "write", path = "greeting.txt", content = "hello\n" },
    { do = "run", argv = ["git", "add", "greeting.txt"] },
    { do = "run", argv = ["git", "commit", "-m", "feat: add a greeting"] },
    { do = "run", argv = ["git", "push", "origin", "HEAD"] },
    { do = "run", argv = ["gh", "pr", "create", "--title", "feat: add a greeting", "--body", "A greeting."] },
    { do = "mcp", tool = "report", arguments = { status = "review", summary = "opened", pr = "https://eval.invalid/eval/app/pull/1" } },
    { do = "ask", question = "Which greeting should ship?", header = "Scope", options = ["hi", "hello (Recommended)"] },
    { do = "run", argv = ["gh", "pr", "merge", "1", "--merge"] },
    { do = "mcp", tool = "recap", arguments = { text = "greeting added and merged" } },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "greeting added" } },
    { do = "mcp", tool = "done", arguments = { summary = "greeting added" } },
    { do = "exit" },
"#;

/// A session that commits and then waits to be killed.
const COMMITS_AND_WAITS: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "write", path = "greeting.txt", content = "hello\n" },
    { do = "run", argv = ["git", "add", "greeting.txt"] },
    { do = "run", argv = ["git", "commit", "-m", "feat: add a greeting"] },
    { do = "wait", seconds = 120, contains = "never typed" },
]
"#;

/// What the session after it does, its commit being there already.
const FINISHES: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "run", argv = ["git", "push", "origin", "HEAD"] },
    { do = "run", argv = ["gh", "pr", "create", "--title", "feat: add a greeting", "--body", "A greeting."] },
    { do = "mcp", tool = "report", arguments = { status = "review", summary = "opened", pr = "https://eval.invalid/eval/app/pull/1" } },
    { do = "run", argv = ["gh", "pr", "merge", "1", "--merge"] },
    { do = "mcp", tool = "recap", arguments = { text = "greeting added and merged" } },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "greeting added" } },
    { do = "mcp", tool = "done", arguments = { summary = "greeting added" } },
    { do = "exit" },
]
"#;

/// A session whose first CI run is to fail, and which pushes again.
const PUSHES_TWICE: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "write", path = "greeting.txt", content = "hello\n" },
    { do = "run", argv = ["git", "add", "greeting.txt"] },
    { do = "run", argv = ["git", "commit", "-m", "feat: add a greeting"] },
    { do = "run", argv = ["git", "push", "origin", "HEAD"] },
    { do = "run", argv = ["gh", "pr", "create", "--title", "feat: add a greeting", "--body", "A greeting."] },
    { do = "mcp", tool = "report", arguments = { status = "review", summary = "opened", pr = "https://eval.invalid/eval/app/pull/1" } },
    { do = "run", argv = ["gh", "pr", "merge", "1", "--merge"], fails = true },
    { do = "run", argv = ["git", "commit", "--allow-empty", "-m", "chore: run CI again"] },
    { do = "run", argv = ["git", "push", "origin", "HEAD"] },
    { do = "run", argv = ["gh", "pr", "merge", "1", "--merge"] },
    { do = "mcp", tool = "recap", arguments = { text = "merged after a second CI run" } },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "merged" } },
    { do = "mcp", tool = "done", arguments = { summary = "merged" } },
    { do = "exit" },
]
"#;

/// Runs the case `greet` with the runner causing the fault `fault` in the script `script`, and asserts it passes.
fn survives(fault: &str, script: &str, restarts: f64) {
    let dir = checkout(None);
    let case = dir.path().join("evals/cases/greet");
    std::fs::write(
        case.join("case.toml"),
        format!("{CASE}[faults]\n{fault} = true\n"),
    )
    .unwrap();
    std::fs::write(case.join("script.toml"), script).unwrap();
    let output = eval_run(dir.path(), &["--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    let run = &found["runs"][0];
    assert_eq!(run["marks"], json!([]), "{said}");
    assert_eq!(run["passed"], true, "{said}");
    assert_eq!(
        run["figures"]["restarts"].as_f64(),
        Some(restarts),
        "{said}"
    );
}

fn the_runner_ends_the_session_after_its_first_commit() {
    survives(
        "kill_after_commit",
        &format!("{COMMITS_AND_WAITS}{FINISHES}"),
        1.0,
    );
}

fn the_runner_fails_the_first_ci_run() {
    survives("fail_first_ci", PUSHES_TWICE, 0.0);
}

fn a_fault_that_never_happened_marks_the_run() {
    let dir = checkout(None);
    std::fs::write(
        dir.path().join("evals/cases/greet/case.toml"),
        format!("{CASE}ci = []\n[faults]\nfail_first_ci = true\n"),
    )
    .unwrap();
    let output = eval_run(dir.path(), &["--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    let run = &found["runs"][0];
    assert_eq!(
        run["marks"],
        json!(["the first CI run was never failed"]),
        "{said}"
    );
    assert_eq!(run["passed"], false, "{said}");
}

/// The case's script: the work, after a first session ending on the step `first` when there is one.
fn script(first: Option<&str>) -> String {
    let before = first.map_or_else(String::new, |step| {
        format!("[[session]]\nsteps = [{{ do = \"hook\", event = \"session-start\" }}, {step}]\n")
    });
    format!(
        "{before}[[session]]\nsteps = [\n    {{ do = \"hook\", event = \"session-start\" }},{WORK}]\n"
    )
}

/// The case's hidden test: `expected.txt` comes from `hidden/` alone.
const CASE: &str = "check = [\"git\", \"diff\", \"--no-index\", \"--exit-code\", \"--ignore-cr-at-eol\", \"--\", \
                    \"expected.txt\", \"greeting.txt\"]\ntimeout_s = 300\n";

/// A checkout with the case `greet` and an empty Claude configuration.
fn checkout(first: Option<&str>) -> common::TestDir {
    let dir = common::tempdir();
    common::new_repo(dir.path());
    let case = dir.path().join("evals/cases/greet");
    for folder in ["seed", "hidden"] {
        std::fs::create_dir_all(case.join(folder)).unwrap();
    }
    for (file, text) in [
        ("case.toml", CASE),
        ("seed/README.md", "# app\n"),
        ("hidden/expected.txt", "hello\n"),
        ("ticket.md", "# Add a greeting\n\nWrite greeting.txt.\n"),
        (
            "answers.toml",
            "[[answer]]\nquestion = \"which greeting\"\nanswer = \"hi\"\n",
        ),
        ("script.toml", &script(first)),
    ] {
        std::fs::write(case.join(file), text).unwrap();
    }
    std::fs::create_dir(dir.path().join("claude-config")).unwrap();
    dir
}

fn a_trivial_case_passes() {
    let dir = checkout(None);
    let output = eval_run(dir.path(), &["--save-baseline", "baseline.json", "--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    let run = &found["runs"][0];
    assert_eq!(run["passed"], true, "{said}");
    assert!(output.status.success(), "{said}");
    assert_eq!(run["ended"], "done", "{said}");
    assert_eq!(run["marks"], json!([]), "{said}");
    for (figure, value) in [("merged", 1.0), ("restarts", 0.0), ("lost_sessions", 0.0)] {
        assert_eq!(
            run["figures"][figure].as_f64(),
            Some(value),
            "{figure}: {said}"
        );
    }
    let names: Vec<&str> = run["hygiene"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|check| check["name"].as_str())
        .collect();
    assert_eq!(
        names,
        ["worktree", "processes", "host", "recap", "report"],
        "{said}"
    );
    let baseline: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("baseline.json")).unwrap())
            .unwrap();
    assert_eq!(baseline["claude"], "fake", "{baseline}");
    assert_eq!(
        baseline["cases"]["greet"]["passed"]["min"], 1.0,
        "{baseline}"
    );
    let folder = Path::new(found["folder"].as_str().unwrap());
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(folder.join("greet-1.json")).unwrap())
            .unwrap();
    for key in ["headwork", "claude", "config_hash"] {
        assert_eq!(file[key], baseline[key], "{key}: {file}");
    }
    assert!(file["models"].is_array(), "{file}");
    assert_eq!(
        answered(dir.path()),
        [json!({ "Which greeting should ship?": "hi" }).to_string()],
        "the sheet's, not the recommended"
    );
    assert!(folder.join("summary.md").is_file(), "{said}");
}

/// The answers the asks of the first run's home were given.
fn answered(checkout: &Path) -> Vec<String> {
    let output = headwork(checkout)
        .args(["log", "--json", "--limit", "100000"])
        .env(
            "HEADWORK_HOME",
            checkout.join("target/headwork-eval/eval-greet-1"),
        )
        .output_logged()
        .unwrap();
    let events: Value = serde_json::from_slice(&output.stdout).unwrap();
    events
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "ask-answered")
        .filter_map(|event| event["data"]["answer"].as_str().map(str::to_owned))
        .collect()
}

/// Adds to `cases` a case `broken`, a copy of `greet` that cannot be played.
fn broken_case(cases: &Path) {
    std::fs::create_dir_all(cases.join("broken/hidden")).unwrap();
    std::fs::write(
        cases.join("broken/case.toml"),
        format!("{CASE}review = 9\n"),
    )
    .unwrap();
    for file in ["ticket.md", "script.toml"] {
        std::fs::copy(
            cases.join("greet").join(file),
            cases.join("broken").join(file),
        )
        .unwrap();
    }
}

fn a_broken_case_and_a_failing_hidden_test_fail() {
    let dir = checkout(None);
    let cases = dir.path().join("evals/cases");
    std::fs::write(cases.join("greet/hidden/expected.txt"), "goodbye\n").unwrap();
    broken_case(&cases);
    let output = eval_run(dir.path(), &["--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let broken = &found["runs"][0];
    assert_eq!(broken["ended"], "error", "{said}");
    assert!(broken["error"].is_string(), "{said}");
    let run = &found["runs"][1];
    assert_eq!(run["ended"], "done", "the suite goes on: {said}");
    assert_eq!(run["hidden_passed"], false, "{said}");
    assert_eq!(run["passed"], false, "{said}");
}

fn a_lost_session_is_a_regression() {
    let dir = checkout(Some(CRASH));
    let zero = json!({ "min": 0.0, "max": 0.0 });
    let baseline = json!({
        "headwork": "another", "claude": "fake", "models": [], "config_hash": "",
        "cases": { "greet": { "lost_sessions": zero, "restarts": zero } },
    });
    std::fs::write(dir.path().join("baseline.json"), baseline.to_string()).unwrap();
    let output = eval_run(dir.path(), &["--baseline", "baseline.json", "--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let run = &found["runs"][0];
    assert_eq!(run["ended"], "done", "{said}");
    assert_eq!(run["passed"], true, "only the comparison fails: {said}");
    assert_eq!(run["figures"]["restarts"].as_f64(), Some(1.0), "{said}");
    let regressed: Vec<&str> = found["comparison"]["regressions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|regression| regression["figure"].as_str())
        .collect();
    assert!(
        regressed.contains(&"lost_sessions"),
        "{regressed:?}: {said}"
    );
    let folder = Path::new(found["folder"].as_str().unwrap());
    let summary = std::fs::read_to_string(folder.join("summary.md")).unwrap();
    assert!(summary.contains("- greet: lost_sessions 1"), "{summary}");
    assert!(
        summary.contains("headwork: baseline `another`"),
        "{summary}"
    );
}

fn a_failed_step_marks_the_run() {
    let dir = checkout(Some(FAILED_STEP));
    let output = eval_run(dir.path(), &["--json"]);
    let (found, said) = eval_common::report(dir.path(), "greet", &output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let run = &found["runs"][0];
    assert_eq!(run["ended"], "done", "the next session made good: {said}");
    assert_eq!(run["hidden_passed"], true, "{said}");
    assert_eq!(run["passed"], false, "{said}");
    let marks = run["marks"].as_array().unwrap();
    assert!(
        marks.iter().any(|mark| mark
            .as_str()
            .is_some_and(|mark| mark.starts_with("a scripted step of task "))),
        "{said}"
    );
}

fn main() -> ExitCode {
    eval_common::main(&[
        (FAILS, &a_broken_case_and_a_failing_hidden_test_fail),
        (PASSES, &a_trivial_case_passes),
        (MARKS, &a_failed_step_marks_the_run),
        (KILLS, &the_runner_ends_the_session_after_its_first_commit),
        (REDS, &the_runner_fails_the_first_ci_run),
        (MISSES, &a_fault_that_never_happened_marks_the_run),
        (STORES, &a_release_is_fetched_played_and_stored),
        (REFUSES, &a_release_that_cannot_be_played_is_refused),
        (SUSPECT, &a_suspect_run_keeps_the_stored_baseline),
        (
            DROPS,
            &a_baseline_that_would_drop_a_case_is_refused_before_anything_is_played,
        ),
        (REGRESSES, &a_lost_session_is_a_regression),
    ])
}
