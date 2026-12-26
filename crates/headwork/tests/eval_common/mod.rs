//! What the harness-less tests of `headwork eval run` share: the command itself, what to show when it fails, and the
//! program's two roles. Started under the name `claude` it is the fake claude; else it answers the two calls `cargo test`
//! and nextest make of a test program and runs the tests asked for, side by side.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, ExitCode, Output};

use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::spawn::Logged as _;
use serde_json::Value;

pub(crate) const HEADWORK: &str = env!("CARGO_BIN_EXE_headwork");

/// `headwork` run from `checkout` as the user runs it, outside any session.
pub(crate) fn headwork(checkout: &Path) -> Command {
    let mut command = Command::new(HEADWORK);
    command
        .current_dir(checkout)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE);
    command
}

/// `headwork eval run` over `checkout`, with this program as the fake claude and `claude-config` as the configuration.
pub(crate) fn eval_run(checkout: &Path, args: &[&str]) -> Output {
    let fake = std::env::current_exe().unwrap();
    headwork(checkout)
        .args(["eval", "run", "--binary", HEADWORK, "--fake-claude"])
        .arg(fake)
        .args(args)
        .env("CLAUDE_CONFIG_DIR", checkout.join("claude-config"))
        .output_logged()
        .unwrap()
}

/// The report printed by `--json`, and what the panes of the home `eval-<case>-1` showed, for a failure message.
pub(crate) fn report(checkout: &Path, case: &str, output: &Output) -> (Value, String) {
    let logs = checkout.join(format!(
        "target/headwork-eval/eval-{case}-1/host/process/logs"
    ));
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

/// The `main` of a test program that doubles as the fake claude.
#[expect(
    clippy::needless_collect,
    reason = "every test is started before the first one is joined"
)]
pub(crate) fn main(tests: &[(&str, &(dyn Fn() + Sync))]) -> ExitCode {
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
    let failed: Vec<&str> = std::thread::scope(|scope| {
        let running: Vec<_> = tests
            .iter()
            .filter(|(name, _)| wanted(name))
            .map(|&(name, test)| (name, scope.spawn(test)))
            .collect();
        running
            .into_iter()
            .filter_map(|(name, test)| test.join().err().map(|_| name))
            .collect()
    });
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        drop(writeln!(std::io::stderr(), "failed: {}", failed.join(", ")));
        ExitCode::FAILURE
    }
}
