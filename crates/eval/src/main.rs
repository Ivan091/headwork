//! `fake-claude`: installed as `claude` in an eval home's `bin`, where it plays the script the home holds for its task.

use std::process::ExitCode;

fn main() -> ExitCode {
    headwork_eval::main(std::env::args().skip(1))
}
