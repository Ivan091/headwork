//! The detached `headwork park` and `headwork resume` the orchestrator's MCP tools and the dashboard start.
//!
//! One place builds the command line, starts the process with its output appended to `<home>/<command>.log`, and logs
//! the [`EVENT_DETACHED`] event, so both callers start it the same way.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use headwork_store::Store;
use serde::Serialize;
use serde_json::Value;

use super::Env;

/// The event a detached park or resume start logs.
pub const EVENT_DETACHED: &str = "detached";

/// Starts a detached process and returns its id: the system's in the server, a fake in tests.
pub trait Detach: std::fmt::Debug {
    /// Starts `command` detached from the caller, its output appended to the file `log`.
    ///
    /// # Errors
    ///
    /// Fails when the log cannot be opened or the process does not start.
    fn detach(&self, command: &mut Command, log: &Path) -> Result<u32>;
}

/// Starts processes detached through [`headwork_adapters::proc::spawn_detached_to`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDetach;

impl Detach for SystemDetach {
    fn detach(&self, command: &mut Command, log: &Path) -> Result<u32> {
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .with_context(|| format!("opening the log {}", log.display()))?;
        let err = out
            .try_clone()
            .with_context(|| format!("sharing the log {}", log.display()))?;
        Ok(
            headwork_adapters::proc::spawn_detached_to(
                command,
                Stdio::from(out),
                Stdio::from(err),
            )?
            .0,
        )
    }
}

/// A detached process that started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Started {
    /// `park` or `resume`.
    pub started: &'static str,
    /// Its process id.
    pub pid: u32,
    /// The file its output is appended to.
    pub log: PathBuf,
    /// What went wrong after the process started (the event could not be logged); the process runs all the same.
    #[serde(skip)]
    pub warning: Option<String>,
}

/// Starts the detached `headwork <command>` with `args` as its flags and logs [`EVENT_DETACHED`] (`command`, `pid`, and
/// `via` when the caller names itself).
///
/// A park writes its start marker first ([`super::park_lock::mark_starting`]), so
/// the window before the process takes the park lock reads as a park starting, and takes it back when the process does
/// not start.
///
/// # Errors
///
/// Fails, naming the command, only when the process does not start. The process runs once it started, so an event that
/// cannot be logged then is the [`Started::warning`], never an error the caller could undo the start on.
pub fn start(
    store: &Store,
    env: &Env<'_>,
    detach: &dyn Detach,
    command: &'static str,
    args: &Value,
    via: Option<&str>,
) -> Result<Started> {
    let mut process = detached_command(env.exe, env.home.root(), command, args);
    let log = env.home.root().join(format!("{command}.log"));
    let parking = command == "park";
    if parking {
        super::park_lock::mark_starting(env.home.root())?;
    }
    let pid = match detach.detach(&mut process, &log) {
        Ok(pid) => pid,
        Err(error) => {
            let error = error.context(format!("`headwork {command}` did not start"));
            if parking && let Err(clear) = super::park_lock::clear_starting(env.home.root()) {
                return Err(error.context(format!("its start marker stayed: {clear:#}")));
            }
            return Err(error);
        }
    };
    let mut data = serde_json::json!({ "command": command, "pid": pid });
    if let Some(via) = via {
        data["via"] = Value::String(via.to_owned());
    }
    let warning = store
        .append_event(env.actor, None, None, EVENT_DETACHED, &data)
        .err()
        .map(|error| {
            format!(
                "`headwork {command}` started (pid {pid}) but its event was not logged: {error}"
            )
        });
    Ok(Started {
        started: command,
        pid,
        log,
        warning,
    })
}

/// The detached `headwork park` or `headwork resume` the orchestrator's tools start: the tool's arguments as flags,
/// and no surface variables, so the run does not count as running in the orchestrator's pane.
pub(crate) fn detached_command(exe: &Path, home: &Path, command: &str, args: &Value) -> Command {
    let mut process = Command::new(exe);
    process.arg(command);
    if command == "park"
        && let Some(seconds) = args.get("deadline_s").and_then(Value::as_u64)
    {
        process.args(["--deadline", &seconds.to_string()]);
    }
    if command == "park" && args.get("keep_orchestrator").and_then(Value::as_bool) == Some(true) {
        process.arg("--keep-orchestrator");
    }
    for var in crate::ops::resume::SURFACE_VARS {
        process.env_remove(var);
    }
    process.arg("--home").arg(home).current_dir(home);
    process
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_park_tool_passes_its_arguments_as_flags_and_drops_the_surface_variables() {
        let exe = Path::new("S:/bin/headwork.exe");
        let home = Path::new("S:/home");
        let cases = [
            (serde_json::json!({}), vec!["park", "--home", "S:/home"]),
            (
                serde_json::json!({ "deadline_s": 30, "keep_orchestrator": true }),
                vec![
                    "park",
                    "--deadline",
                    "30",
                    "--keep-orchestrator",
                    "--home",
                    "S:/home",
                ],
            ),
            (
                serde_json::json!({ "keep_orchestrator": false }),
                vec!["park", "--home", "S:/home"],
            ),
        ];
        for (args, expected) in cases {
            let command = detached_command(exe, home, "park", &args);
            assert_eq!(args_of(&command), expected, "{args}");
            for var in crate::ops::resume::SURFACE_VARS {
                assert!(
                    command
                        .get_envs()
                        .any(|(key, value)| key == var && value.is_none()),
                    "{var} is removed"
                );
            }
        }
        let resume = detached_command(
            exe,
            home,
            "resume",
            &serde_json::json!({ "keep_orchestrator": true }),
        );
        assert_eq!(
            args_of(&resume),
            ["resume", "--home", "S:/home"],
            "park flags only for park"
        );
    }
}
