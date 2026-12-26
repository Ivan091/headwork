//! `headwork job hold`: the process that runs a job on Windows and holds everything the job starts
//! ([`headwork_adapters::jobhold`]).
//!
//! It and a stop talk through files named `<log>.<job id>` and an ending: `.held` names the holder's pid, `.stop`
//! asks it to end the job, and `.left` names what would not end. The holder leaves only when its job is empty, so while
//! it lives the job does.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use headwork_adapters::jobhold::Holder;
use headwork_adapters::proc;
use headwork_adapters::spawn::Logged;
use headwork_core::gate::GateClass;

use crate::home::Home;

/// How often the holder looks for a stop request and at its job.
const POLL: Duration = Duration::from_millis(200);

/// How long the holder tries before it names what would not end.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

/// The file of the given kind of the holder whose files begin with `files`.
#[must_use]
pub fn file(files: &Path, kind: &str) -> PathBuf {
    let mut name = files.as_os_str().to_owned();
    name.push(format!(".{kind}"));
    PathBuf::from(name)
}

/// The pid of the holder whose files begin with `files`.
#[must_use]
pub fn holder_pid(files: &Path) -> Option<u32> {
    std::fs::read_to_string(file(files, "held"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Runs the job's command, through the gate when `gate` names one, holding everything it starts; returns its exit
/// code.
///
/// # Errors
///
/// Fails when the job object cannot be made or read, or the command cannot run.
pub fn hold(
    home: Option<Home>,
    files: &Path,
    gate: Option<GateClass>,
    argv: Vec<OsString>,
) -> Result<u8> {
    let holder = Holder::new()?;
    for kind in ["stop", "left"] {
        std::fs::remove_file(file(files, kind)).ok();
    }
    std::fs::write(file(files, "held"), std::process::id().to_string())
        .with_context(|| format!("writing {}", file(files, "held").display()))?;
    let run = std::thread::spawn(move || run(home, gate, &argv));
    let mut asked: Option<Instant> = None;
    let jobs_dir = files.parent().unwrap_or(files);
    loop {
        std::thread::sleep(POLL);
        if asked.is_none() && file(files, "stop").exists() {
            asked = Some(Instant::now());
        }
        let others = holder.others()?;
        if let Some(since) = asked {
            if others.is_empty() {
                break;
            }
            holder.end_others(jobs_dir)?;
            if since.elapsed() >= GIVE_UP_AFTER {
                let left = names(&holder.others()?);
                std::fs::write(file(files, "left"), left).ok();
            }
        } else if run.is_finished() && !others.iter().any(|pid| proc::is_zellij_server(*pid)) {
            break;
        }
    }
    let limit = Instant::now() + Duration::from_secs(2);
    while !run.is_finished() && Instant::now() < limit {
        std::thread::sleep(POLL);
    }
    for kind in ["held", "stop", "left"] {
        std::fs::remove_file(file(files, kind)).ok();
    }
    if run.is_finished() {
        run.join()
            .map_err(|_| anyhow::anyhow!("the job's runner panicked"))?
    } else {
        Ok(1)
    }
}

fn run(home: Option<Home>, gate: Option<GateClass>, argv: &[OsString]) -> Result<u8> {
    let mut err = std::io::stderr();
    if let (Some(class), Some(home)) = (gate, home) {
        return super::gate::run(&home, class, false, argv, &mut err);
    }
    let (program, rest) = argv.split_first().context("no command to run")?;
    match Command::new(program).args(rest).status_logged() {
        Ok(status) => Ok(status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1)),
        Err(error) => {
            writeln!(
                err,
                "headwork: starting `{}`: {error}",
                program.to_string_lossy()
            )?;
            Ok(super::gate::NOT_STARTED)
        }
    }
}

/// `image pid` of each running process, comma separated.
#[must_use]
pub fn names(pids: &[u32]) -> String {
    pids.iter()
        .filter_map(|&pid| proc::identify(pid).map(|found| format!("{} {pid}", found.image)))
        .collect::<Vec<_>>()
        .join(", ")
}
