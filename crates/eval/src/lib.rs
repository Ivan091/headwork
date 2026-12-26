//! The fake claude of the evaluation suite: it takes `claude`'s argv and environment, plays a script of hook events, MCP
//! calls and commands against the real `headwork`, and writes a transcript as Claude Code does (`docs/operations.md`,
//! "The fake claude").
//!
//! It runs only over an eval home.

mod argv;
mod error;
mod input;
mod mcp;
mod script;
mod session;
#[cfg(test)]
mod test_tmp;
mod transcript;

use std::io::Write as _;
use std::process::ExitCode;

pub use argv::Args;
pub use error::Error;
pub use script::{Script, Step};
pub use session::{Env, play};

/// The folder of an eval home the scripts lie in.
pub const SCRIPTS_DIR: &str = "scripts";

/// The folder of an eval home an answer to an open `ask` is dropped in, one file per session name.
pub const ANSWERS_DIR: &str = "answers";

/// The script of a task the home names no script of its own for.
pub const DEFAULT_SCRIPT: &str = "default";

/// The exit code of a script that failed: an unreadable script or a step that did not go as it says.
pub const FAILED: u8 = 70;

/// Plays the session `args` describe, with the environment of this process, and returns its exit code. A failure is
/// written to standard error, which the pane's log keeps.
pub fn main(args: impl IntoIterator<Item = String>) -> ExitCode {
    let ran = Args::parse(args).and_then(|args| play(&args, &Env::read()?));
    match ran {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            drop(writeln!(std::io::stderr(), "fake claude: {error}"));
            ExitCode::from(FAILED)
        }
    }
}
