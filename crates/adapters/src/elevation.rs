//! Whether this process runs from an administrator console, read from `whoami` and `reg` since `unsafe` is forbidden.
//!
//! A Zellij session made by an elevated process has an elevated server that ordinary processes cannot reach.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crate::timed;

/// The integrity levels of an elevated process: high and system.
const ELEVATED_SIDS: [&str; 2] = ["S-1-16-12288", "S-1-16-16384"];

const UAC_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";

const UAC_VALUE: &str = "EnableLUA";

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether an elevated session would hide from ordinary processes, from what `whoami /groups /fo csv /nh` and
/// `reg query` of `EnableLUA` printed (`None` when a command did not run).
///
/// Unknown elevation answers no. So does UAC switched off, since every process is then elevated and reaches the others.
#[must_use]
pub fn hides_sessions(groups: Option<&str>, uac: Option<&str>) -> bool {
    let elevated =
        groups.is_some_and(|groups| ELEVATED_SIDS.iter().any(|sid| groups.contains(sid)));
    let uac_off = uac.is_some_and(|text| {
        text.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some(UAC_VALUE) && words.last() == Some("0x0")
        })
    });
    elevated && !uac_off
}

/// [`hides_sessions`] for this process; always no outside Windows.
#[must_use]
pub fn this_process_hides_sessions() -> bool {
    if !cfg!(windows) {
        return false;
    }
    let groups = system32("whoami.exe", &["/groups", "/fo", "csv", "/nh"]);
    if !hides_sessions(groups.as_deref(), None) {
        return false;
    }
    let uac = system32("reg.exe", &["query", UAC_KEY, "/v", UAC_VALUE]);
    hides_sessions(groups.as_deref(), uac.as_deref())
}

/// What the program `name` of `%SystemRoot%\System32` printed, by full path: Git Bash has a `whoami` of its own.
fn system32(name: &str, args: &[&str]) -> Option<String> {
    let root = std::env::var_os("SystemRoot")?;
    let program = PathBuf::from(root).join("System32").join(name);
    let ran = timed::run(Command::new(program).args(args), PROBE_TIMEOUT).ok()?;
    ran.success().then_some(ran.stdout)
}
