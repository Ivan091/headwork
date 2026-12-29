//! The `heavy-ungated` rule: cargo build, test, clippy and bench, and `check.sh`, run inside a gate.
//!
//! The shell reader makes `bash scripts/check.sh` a command whose program is `scripts/check.sh`, and `headwork gate run
//! cpu -- cargo test` one command whose program is `headwork`, so a gated command never shows up as a command of its
//! own: the rule only has to refuse the heavy commands it sees and let the gate commands through.

use super::shell::SimpleCommand;
use super::{Decision, RuleId};

/// The cargo subcommands that keep the machine busy.
const HEAVY_CARGO: &[&str] = &["build", "test", "clippy", "bench"];

/// Cargo options before the subcommand whose value is the next word.
const CARGO_VALUE_OPTIONS: &[&str] = &[
    "--manifest-path",
    "--config",
    "--color",
    "--explain",
    "-C",
    "-Z",
];

/// The refusal's text.
const HINT: &str = "heavy work outside a gate: run it as `headwork gate run cpu -- <the command>`; a gated check may wait \
                    for a free slot, so run long ones in the background (`job_start` with `gate: \"cpu\"`)";

/// Refuses a heavy command that does not run under `headwork gate run <class> --` or a `heavy.sh` wrapper: behind either,
/// the program of the command is the wrapper, which is not heavy.
pub(super) fn check_heavy(command: &SimpleCommand) -> Option<Decision> {
    is_heavy(command).then(|| Decision::deny(RuleId::HeavyUngated, HINT))
}

/// The whole `line` as one command of the cpu gate: `headwork gate run cpu -- bash -c '<line>'`, single quotes escaped.
#[must_use]
pub(super) fn gated_line(line: &str) -> String {
    format!(
        "headwork gate run cpu -- bash -c '{}'",
        line.replace('\'', "'\\''")
    )
}

/// `check.sh` by its file name (`precheck.sh` is not it), or a heavy cargo subcommand.
fn is_heavy(command: &SimpleCommand) -> bool {
    (command.program_name() == "check.sh" && !asks_for_help(command)) || is_heavy_cargo(command)
}

fn asks_for_help(command: &SimpleCommand) -> bool {
    command
        .args()
        .iter()
        .any(|word| word == "--help" || word == "-h")
}

fn is_heavy_cargo(command: &SimpleCommand) -> bool {
    command.program_name() == "cargo"
        && cargo_subcommand(command.args()).is_some_and(|sub| HEAVY_CARGO.contains(&sub))
}

/// The first word after cargo's `+toolchain` and its global options, the value of an option in
/// [`CARGO_VALUE_OPTIONS`] skipped with it.
fn cargo_subcommand(args: &[String]) -> Option<&str> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if CARGO_VALUE_OPTIONS.contains(&word.as_str()) {
            words.next();
        } else if !word.starts_with('+') && !word.starts_with('-') {
            return Some(word);
        }
    }
    None
}
