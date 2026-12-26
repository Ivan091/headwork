//! The fake claude over an eval home with the process host: a spawned task runs its script and closes through the checked
//! path. This test program is the fake too, when it is started under the name `claude`.
//!
//! It has no harness, so it answers the two calls `cargo test` and nextest make of one by itself.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use headwork_adapters::forge::Forge;
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged;
use headwork_core::TaskState;

const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

const TEST: &str = "a_scripted_task_reports_is_done_exits_and_closes";

const SCRIPT: &str = r#"
[[session]]
steps = [
    { do = "hook", event = "session-start" },
    { do = "write", path = "notes.txt", content = "scripted\n" },
    { do = "run", argv = ["git", "add", "notes.txt"] },
    { do = "run", argv = ["git", "rm", "-f", "-q", "notes.txt"] },
    { do = "ask", question = "Go on?", header = "Scope", options = ["Yes", "No"], answer = "Yes" },
    { do = "mcp", tool = "report", arguments = { status = "done", summary = "scripted" } },
    { do = "mcp", tool = "done", arguments = { summary = "scripted" } },
    { do = "exit" },
]
"#;

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn headwork(home: Option<&Path>, dir: &Path, path: &std::ffi::OsStr, args: &[&str]) {
    let mut command = Command::new(HEADWORK);
    command
        .args(args)
        .current_dir(dir)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env("PATH", path);
    if let Some(home) = home {
        command.env("HEADWORK_HOME", home);
    }
    let output = command.output_logged().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What the panes of the home showed.
fn screens(home: &Path) -> String {
    std::fs::read_dir(home.join("host/process/logs"))
        .into_iter()
        .flatten()
        .filter_map(|log| std::fs::read_to_string(log.ok()?.path()).ok())
        .collect()
}

fn a_scripted_task_closes() {
    let checkout = common::tempdir();
    common::new_repo(checkout.path());
    let decoy = checkout.path().join("decoy");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::copy(HEADWORK, decoy.join(executable("claude"))).unwrap();
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(decoy).chain(std::env::split_paths(&old))).unwrap();

    headwork(None, checkout.path(), &path, &["eval", "init", "fake"]);
    let home = checkout.path().join("target/headwork-eval/fake");
    let main = home.join("projects/app");
    let gh = home.join("bin").join(executable("gh"));
    let ci = ["git", "--version"].map(str::to_owned);
    let repo = Forge::of_home(&home).create("app", &ci, &gh).unwrap();
    common::git(
        &home.join("projects"),
        &["clone", "--quiet", &slashed(&repo.origin()), "app"],
    );
    common::git(&main, &["checkout", "--quiet", "-B", "master"]);
    common::git(&main, &["commit", "--quiet", "--allow-empty", "-m", "seed"]);
    common::git(&main, &["push", "--quiet", "origin", "master"]);
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[machine]\nhost = \"process\"\n\n[project.app]\nmain = \"{}\"\n",
            slashed(&main)
        ),
    )
    .unwrap();
    std::fs::copy(
        std::env::current_exe().unwrap(),
        home.join("bin").join(executable("claude")),
    )
    .unwrap();
    std::fs::create_dir(home.join("scripts")).unwrap();
    std::fs::write(home.join("scripts/default.toml"), SCRIPT).unwrap();
    let brief = home.join("brief.md");
    std::fs::write(&brief, "# Task\n\nDo it.\n").unwrap();

    headwork(
        Some(&home),
        &home,
        &path,
        &["spawn", "app", "thing", &brief.display().to_string()],
    );

    let store = headwork_store::Store::open(&home.join("state.db")).unwrap();
    let id = store.find_task("app-thing").unwrap().unwrap().id;
    let deadline = Instant::now() + Duration::from_secs(120);
    while store.task(id).unwrap().state != TaskState::Closed {
        assert!(
            Instant::now() < deadline,
            "the task is {} and the panes showed:\n{}",
            store.task(id).unwrap().state,
            screens(&home)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        std::fs::read_dir(home.join("claude/projects"))
            .unwrap()
            .next()
            .is_some(),
        "the session left a transcript"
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
    if has("--list") {
        if !has("--ignored") {
            let mut out = std::io::stdout().lock();
            writeln!(out, "{TEST}: test").unwrap();
        }
        return ExitCode::SUCCESS;
    }
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    if filters.is_empty() || filters.iter().any(|filter| TEST.contains(filter.as_str())) {
        a_scripted_task_closes();
    }
    ExitCode::SUCCESS
}
