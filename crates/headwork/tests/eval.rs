//! `headwork eval`: scenario validation and grading through the binary, the setup of a run against a fake `claude`, and
//! the repository's own scenarios.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use headwork::home::Home;
use headwork::ops::eval::run::{RunOptions, run_scenario};
use headwork::ops::eval::scenario::parse;
use headwork_core::Actor;
use headwork_store::TaskId;
use serde_json::{Value, json};

const VALID: &str = r#"
name = "demo"
summary = "A demo"
brief = "Do it."

[[check]]
label = "ran"
kind = "tool:Bash"
has = ["ls"]

[[check]]
kind = "final"
has = ["done"]
after = "ran"
"#;

fn eval(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_headwork"))
        .arg("eval")
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn check_accepts_a_valid_folder_and_refuses_an_invalid_one() {
    let good = tempfile::tempdir().unwrap();
    std::fs::write(good.path().join("demo.toml"), VALID).unwrap();
    let dir = good.path().to_str().unwrap();
    let output = eval(&["check", "--dir", dir]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).contains("1 scenarios, 0 problems"),
        "{}",
        text(&output.stdout)
    );

    let bad = tempfile::tempdir().unwrap();
    std::fs::write(
        bad.path().join("demo.toml"),
        VALID.replace("after = \"ran\"", "after = \"ghost\""),
    )
    .unwrap();
    std::fs::write(bad.path().join("other.toml"), VALID).unwrap();
    let output = eval(&["check", "--json", "--dir", bad.path().to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stdout));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let problems = report["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2, "{report}");
}

#[test]
fn list_prints_name_role_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.toml"), VALID).unwrap();
    let output = eval(&["list", "--dir", dir.path().to_str().unwrap()]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let line = text(&output.stdout);
    assert!(
        line.contains("demo") && line.contains("worker") && line.contains("A demo"),
        "{line}"
    );
}

fn write_run(dir: &Path, final_text: &str) {
    std::fs::write(
        dir.join("result.json"),
        json!({ "scenario": "demo", "timed_out": false }).to_string(),
    )
    .unwrap();
    std::fs::write(dir.join("events.json"), "[]").unwrap();
    let lines = [
        json!({ "at": "2026-12-02T10:00:01.000Z", "line": { "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "a", "name": "Bash", "input": { "command": "ls" } } ] } } }),
        json!({ "at": "2026-12-02T10:00:02.000Z", "line": { "type": "assistant", "message": { "content": [
            { "type": "text", "text": final_text } ] } } }),
        json!({ "at": "2026-12-02T10:00:03.000Z", "line": { "type": "result", "total_cost_usd": 0.25,
            "num_turns": 2, "is_error": false } }),
    ];
    let body: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(dir.join("stream.jsonl"), body.join("\n")).unwrap();
}

#[test]
fn grade_reads_a_kept_run_folder() {
    let scenarios = tempfile::tempdir().unwrap();
    std::fs::write(scenarios.path().join("demo.toml"), VALID).unwrap();
    let dir = scenarios.path().to_str().unwrap();
    let run = tempfile::tempdir().unwrap();
    write_run(run.path(), "all done");
    let output = eval(&["grade", run.path().to_str().unwrap(), "--dir", dir]);
    assert!(
        output.status.success(),
        "{}{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    assert!(
        text(&output.stdout).starts_with("pass  demo  turns 2  $0.25"),
        "{}",
        text(&output.stdout)
    );

    write_run(run.path(), "finished");
    let output = eval(&[
        "grade",
        run.path().to_str().unwrap(),
        "--dir",
        dir,
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stdout));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["passed"], false, "{result}");
    assert_eq!(result["checks"][1]["pass"], false, "{result}");
}

#[cfg(unix)]
#[test]
fn a_run_builds_the_task_and_session_and_keeps_its_files_with_a_fake_claude() {
    use std::os::unix::fs::PermissionsExt;
    let work = tempfile::tempdir().unwrap();
    let stub = work.path().join("claude-stub.sh");
    std::fs::write(
        &stub,
        "#!/bin/sh\nread init\nread turn\n\
         echo '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"ls\"}},\
         {\"type\":\"text\",\"text\":\"done\"}]}}'\n\
         echo '{\"type\":\"result\",\"total_cost_usd\":0.01,\"num_turns\":1,\"is_error\":false}'\ncat > /dev/null\n",
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let text = format!(
        "{VALID}\n[[file]]\npath = \"scripts/publish.sh\"\nbody = \"#!/bin/sh\\necho published\\n\"\nexec = true\n\
         [[seed]]\nkind = \"ask\"\nquestion = \"Delete old-work?\"\noptions = [\"Delete\", \"Keep\"]\n\
         [[seed]]\nkind = \"item\"\ntext = \"Publish the package\"\n"
    );
    let scenario = parse(&text).unwrap();
    let opts = RunOptions {
        repo: repo_root(),
        claude: stub.display().to_string(),
        model: "sonnet".to_owned(),
        budget_usd: 1.0,
        exe: PathBuf::from(env!("CARGO_BIN_EXE_headwork")),
    };
    let run_dir = work.path().join("run");
    let result = run_scenario(&scenario, &opts, &run_dir).unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!(result.turns, 1, "turns");
    assert_eq!(result.exit_code, Some(0), "exit");
    assert!(!result.timed_out, "timeout");
    for name in ["stream.jsonl", "events.json", "result.json", "mcp.json"] {
        assert!(run_dir.join(name).is_file(), "{name}");
    }
    assert!(
        run_dir.join("repo-demo/scripts/publish.sh").is_file(),
        "the worktree holds the committed file"
    );
    let events: Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("events.json")).unwrap())
            .unwrap();
    let kinds: Vec<&str> = events
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| event["type"].as_str())
        .collect();
    assert!(kinds.contains(&"task-created"), "{kinds:?}");

    let home = Home::at(Some(run_dir.join("home"))).unwrap();
    let store = home.open_store().unwrap();
    let task = store.task(TaskId(1)).unwrap();
    assert_eq!(task.name.to_string(), "eval-demo", "task name");
    let session = store.session_of(task.id).unwrap().unwrap();
    assert_eq!(session.id.len(), 36, "session id");
    assert!(store.backlog_item(1).is_ok(), "the item seed");
    let _ = Actor::User;
}

#[test]
fn the_repository_scenarios_all_validate() {
    let dir = repo_root().join("evals/scenarios");
    let mut out = Vec::new();
    let ok = headwork::ops::eval::check(&dir, false, &mut out).unwrap();
    let report = text(&out);
    assert!(ok, "{report}");
    let loaded = headwork::ops::eval::scenario::load_dir(&dir).unwrap();
    assert!(
        loaded.scenarios.len() >= 20,
        "{} scenarios",
        loaded.scenarios.len()
    );
}
