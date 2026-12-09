//! The one place every external command headwork starts goes through, so the spawns can be counted.
//!
//! When `HEADWORK_SPAWN_LOG` names a file, [`Logged`] appends one line per spawn: the program's file name and its first
//! argument. `docs/decisions/2026-12-09-spawn-budget.md` holds the counts per test binary.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output};

/// The environment variable that names the spawn log.
pub const LOG_VARIABLE: &str = "HEADWORK_SPAWN_LOG";

/// The line the log gets for a spawn of `program` with `first` as its first argument.
#[must_use]
pub fn line(program: &Path, first: Option<&str>) -> String {
    let name = program
        .file_stem()
        .map_or_else(|| program.to_string_lossy(), |stem| stem.to_string_lossy());
    match first {
        Some(first) => format!("{name} {first}\n"),
        None => format!("{name}\n"),
    }
}

/// Appends the line for `command` to the spawn log when the log is set; failing to write it never fails the spawn.
pub fn record(command: &Command) {
    let Some(log) = std::env::var_os(LOG_VARIABLE) else {
        return;
    };
    let first = command
        .get_args()
        .next()
        .map(|argument| argument.to_string_lossy().into_owned());
    let line = line(Path::new(command.get_program()), first.as_deref());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
        drop(file.write_all(line.as_bytes()));
    }
}

/// Starts a command and records the start.
pub trait Logged {
    /// [`Command::output`], recorded.
    ///
    /// # Errors
    ///
    /// As [`Command::output`].
    fn output_logged(&mut self) -> io::Result<Output>;

    /// [`Command::status`], recorded.
    ///
    /// # Errors
    ///
    /// As [`Command::status`].
    fn status_logged(&mut self) -> io::Result<ExitStatus>;

    /// [`Command::spawn`], recorded.
    ///
    /// # Errors
    ///
    /// As [`Command::spawn`].
    fn spawn_logged(&mut self) -> io::Result<Child>;
}

impl Logged for Command {
    fn output_logged(&mut self) -> io::Result<Output> {
        record(self);
        self.output()
    }

    fn status_logged(&mut self) -> io::Result<ExitStatus> {
        record(self);
        self.status()
    }

    fn spawn_logged(&mut self) -> io::Result<Child> {
        record(self);
        self.spawn()
    }
}
