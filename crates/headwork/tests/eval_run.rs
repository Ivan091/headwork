//! `headwork eval run` end to end: a case played by the fake claude over a fresh eval home, scored, and a planted
//! regression against a baseline. This test program is the fake, when it is started under the name `claude`.
//!
//! It has no harness, so it answers the two calls `cargo test` and nextest make of one by itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode, Output};

use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use serde_json::{Value, json};

const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

const PASSES: &str = "a_trivial_case_passes_and_saves_a_baseline";
const REGRESSES: &str = "a_lost_session_is_a_regression_against_the_baseline";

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

fn script(crash_first: bool) -> String {
    let crashing = if crash_first {
        "[[session]]\nsteps = [{ do = \"hook\", event = \"session-start\" }, { do = \"crash\" }]\n"
    } else {
        ""
    };
    format!(
        "{crashing}[[session]]\nsteps = [\n    {{ do = \"hook\", event = \"session-start\" }},{WORK}]\n"
    )
}

/// A checkout with the case `greet` and an empty Claude configuration.
fn checkout(crash_first: bool) -> common::TestDir {
    let dir = common::tempdir();
    common::new_repo(dir.path());
    let case = dir.path().join("evals/cases/greet");
    for folder in ["seed", "hidden"] {
        std::fs::create_dir_all(case.join(folder)).unwrap();
    }
    for (file, text) in [
        (
            "case.toml",
            "check = [\"git\", \"grep\", \"-q\", \"hello\", \"--\", \"greeting.txt\"]\ntimeout_s = 300\n",
        ),
        ("seed/README.md", "# app\n"),
        ("hidden/expected.txt", "hello\n"),
        ("ticket.md", "# Add a greeting\n\nWrite greeting.txt.\n"),
        (
            "answers.toml",
            "[[answer]]\nquestion = \"which greeting\"\nanswer = \"hi\"\n",
        ),
        ("script.toml", &script(crash_first)),
    ] {
        std::fs::write(case.join(file), text).unwrap();
    }
    std::fs::create_dir(dir.path().join("claude-config")).unwrap();
    dir
}

fn eval_run(checkout: &Path, args: &[&str]) -> Output {
    let fake = std::env::current_exe().unwrap();
    Command::new(HEADWORK)
        .args(["eval", "run", "--binary", HEADWORK, "--fake-claude"])
        .arg(fake)
        .args(args)
        .current_dir(checkout)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env("CLAUDE_CONFIG_DIR", checkout.join("claude-config"))
        .output_logged()
        .unwrap()
}

/// The report printed by `--json`, and what the panes of the run's home showed, for a failure message.
fn report(checkout: &Path, output: &Output) -> (Value, String) {
    let logs = checkout.join("target/headwork-eval/eval-greet-1/host/process/logs");
    let panes: String = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .filter_map(|log| std::fs::read_to_string(log.ok()?.path()).ok())
        .collect();
    let said = format!(
        "{}\n{}\n{panes}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (parsed, said)
}

fn a_trivial_case_passes() {
    let dir = checkout(false);
    let output = eval_run(dir.path(), &["--save-baseline", "baseline.json", "--json"]);
    let (found, said) = report(dir.path(), &output);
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
    assert!(folder.join("greet-1.json").is_file(), "{said}");
    assert!(folder.join("summary.md").is_file(), "{said}");
}

fn a_lost_session_is_a_regression() {
    let dir = checkout(true);
    let zero = json!({ "min": 0.0, "max": 0.0 });
    let baseline = json!({
        "headwork": "another", "claude": "fake", "models": [], "config_hash": "",
        "cases": { "greet": { "lost_sessions": zero, "restarts": zero } },
    });
    std::fs::write(dir.path().join("baseline.json"), baseline.to_string()).unwrap();
    let output = eval_run(dir.path(), &["--baseline", "baseline.json", "--json"]);
    let (found, said) = report(dir.path(), &output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let run = &found["runs"][0];
    assert_eq!(run["ended"], "done", "{said}");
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

fn main() -> ExitCode {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_default();
    if Path::new(&program)
        .file_stem()
        .is_some_and(|stem| stem == "claude")
    {
        return headwork_eval::main(args);
    }
    let args: Vec<String> = args.collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let tests: [(&str, fn()); 2] = [
        (PASSES, a_trivial_case_passes),
        (REGRESSES, a_lost_session_is_a_regression),
    ];
    if has("--list") {
        if !has("--ignored") {
            let mut out = std::io::stdout().lock();
            for (name, _) in tests {
                writeln!(out, "{name}: test").unwrap();
            }
        }
        return ExitCode::SUCCESS;
    }
    let exact = has("--exact");
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let wanted = |name: &str| {
        filters.is_empty()
            || filters.iter().any(|filter| {
                if exact {
                    *filter == name
                } else {
                    name.contains(filter.as_str())
                }
            })
    };
    for (name, test) in tests {
        if wanted(name) {
            test();
        }
    }
    ExitCode::SUCCESS
}
