//! The I/O side of [`headwork_core::test_guard`].
//!
//! It reads the process table, keeps the record of the programs tests started detached, and appends every refusal to
//! `refused-kills.log` in the tests' temporary root (`target/tmp`).
//!
//! The table is read only when something is about to be ended or closed, or a program is started detached, and only
//! while `HEADWORK_TEST_TMP` is set: cargo sets it for every test binary (`.cargo/config.toml`), nextest too
//! (`.config/nextest.toml`), and every program they start inherits it, so an installed headwork never pays for a scan.
//! The variable only gates the scan: whether this process runs under test is still read from its ancestors. Outside a
//! test runner every call lets the operation through.

use std::io::Write as _;
use std::panic::Location;
use std::path::PathBuf;

use headwork_core::test_guard::{self, KillVerdict, Process, Spawned};

/// The file every refusal is appended to, in the tests' temporary root; `scripts/check.sh` fails when it is not empty.
pub const REFUSED_LOG: &str = "refused-kills.log";

/// The file the programs tests started detached are recorded in, one `<pid> <start>` per line.
pub const SPAWNED_LOG: &str = "test-spawned.log";

/// The tests' temporary root, `HEADWORK_TEST_TMP`; while it is unset nothing runs under a test runner of this
/// repository and the guard reads nothing.
pub(crate) fn tmp_root() -> Option<PathBuf> {
    std::env::var_os("HEADWORK_TEST_TMP")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Every process with its parent and start time; the command line only for this process and its ancestors.
pub(crate) fn read_table() -> Vec<Process> {
    read_table_where(|_| false)
}

/// Every process with its parent and start time; the command line for this process, its ancestors and the rows
/// `argv_for` names.
pub(crate) fn read_table_where(argv_for: impl Fn(&Process) -> bool) -> Vec<Process> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut table: Vec<Process> = system
        .processes()
        .values()
        .map(|process| Process {
            pid: process.pid().as_u32(),
            parent: process.parent().map(Pid::as_u32),
            image: process.name().to_string_lossy().into_owned(),
            started: process.start_time(),
            argv: Vec::new(),
        })
        .collect();
    let chain: Vec<Pid> = test_guard::ancestry(&table, std::process::id())
        .into_iter()
        .chain(table.iter().filter(|process| argv_for(process)))
        .map(|process| Pid::from_u32(process.pid))
        .collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&chain),
        false,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    for row in &mut table {
        if let Some(process) = system
            .process(Pid::from_u32(row.pid))
            .filter(|_| chain.contains(&Pid::from_u32(row.pid)))
        {
            row.argv = process
                .cmd()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
        }
    }
    table
}

pub(crate) fn read_spawned() -> Vec<Spawned> {
    let Some(text) =
        tmp_root().and_then(|root| std::fs::read_to_string(root.join(SPAWNED_LOG)).ok())
    else {
        return Vec::new();
    };
    parse_spawned(&text)
}

/// The records of the latest run in the text of `test-spawned.log`.
///
/// Those after its last run header (`# run <time> pid=<pid> <args>`, written by `scripts/check.sh`), so a pid recorded in
/// an earlier run, and reused since, never counts. A line that is not `<pid> <start>` is skipped.
#[must_use]
pub fn parse_spawned(text: &str) -> Vec<Spawned> {
    let lines: Vec<&str> = text.lines().collect();
    let from = lines
        .iter()
        .rposition(|line| line.starts_with("# run "))
        .map_or(0, |at| at + 1);
    lines
        .into_iter()
        .skip(from)
        .filter_map(|line| {
            let (pid, started) = line.split_once(' ')?;
            Some(Spawned {
                pid: pid.trim().parse().ok()?,
                started: started.trim().parse().ok()?,
            })
        })
        .collect()
}

/// Appends `line` to `name` in the tests' temporary root; when that fails the line goes to stderr, so a refusal is
/// never lost without a trace.
fn append(name: &str, line: &str) {
    let written = tmp_root()
        .ok_or_else(|| std::io::Error::other("HEADWORK_TEST_TMP is not set"))
        .and_then(|root| {
            std::fs::create_dir_all(&root)?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join(name))?
                .write_all(line.as_bytes())
        });
    if let Err(error) = written {
        drop(std::io::stderr().write_all(
            format!("headwork test guard: could not write {name} ({error}): {line}").as_bytes(),
        ));
    }
}

/// One refusal line: the time, the test binary and its arguments (nextest names the test there), the thread (a
/// `cargo test` thread is named after its test), this program, `HEADWORK_HOME`, what was refused, why, and the caller.
fn log_refusal(table: &[Process], what: &str, why: &str, caller: &Location<'_>) {
    let me = std::process::id();
    let chain = test_guard::ancestry(table, me);
    let runner = chain
        .iter()
        .position(|process| test_guard::is_runner(&process.image, &process.argv));
    let binary = runner
        .and_then(|at| at.checked_sub(1))
        .and_then(|at| chain.get(at))
        .map_or_else(String::new, |process| {
            if process.argv.is_empty() {
                process.image.clone()
            } else {
                process.argv.join(" ")
            }
        });
    let program = chain
        .first()
        .map_or_else(String::new, |process| process.argv.join(" "));
    let thread = std::thread::current().name().unwrap_or("").to_owned();
    let home = std::env::var("HEADWORK_HOME").unwrap_or_default();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let line = [
        format!("at={at}"),
        format!("test_binary={binary}"),
        format!("thread={thread}"),
        format!("program={program}"),
        format!("pid={me}"),
        format!("HEADWORK_HOME={home}"),
        format!("refused={what}"),
        format!("why={why}"),
        format!("caller={caller}"),
    ]
    .join("\t")
        + "\n";
    append(REFUSED_LOG, &line);
}

/// Logs one refused kill and returns the error text: `what` names the process, its image and, for a tree, the root.
fn refuse(
    table: &[Process],
    victim: u32,
    root: Option<u32>,
    refusal: test_guard::Refusal,
    caller: &Location<'_>,
) -> String {
    let image = table
        .iter()
        .find(|process| process.pid == victim)
        .map_or("?", |process| process.image.as_str());
    let what = root.map_or_else(
        || format!("process {victim} ({image})"),
        |root| format!("process {victim} ({image}) in the tree of {root}"),
    );
    log_refusal(table, &what, refusal.describe(), caller);
    format!("refused under test to end {what}: {}", refusal.describe())
}

/// Why ending process `target` is refused, when this process runs under a test runner and `target` is not its to end
/// (see [`test_guard::judge_kill`]); the refusal is logged. `None` lets the kill through.
#[must_use]
pub fn kill_refusal(target: u32, caller: &Location<'_>) -> Option<String> {
    tmp_root()?;
    let table = read_table();
    match test_guard::judge_kill(&table, std::process::id(), target, &read_spawned()) {
        KillVerdict::NotUnderTest | KillVerdict::Allowed => None,
        KillVerdict::Refused(refusal) => Some(refuse(&table, target, None, refusal, caller)),
    }
}

/// Why ending the tree of `root` is refused: this process runs under a test runner and one of `victims` is not its to end.
///
/// `victims` is the tree, root first, planned from `table`, which the guard judges too, so a pid reused between two reads
/// cannot slip through. The first refusal is logged, naming the root, the process and its image, and the caller (see
/// [`test_guard::judge_tree`]). `None` lets the whole kill through.
#[must_use]
pub fn tree_refusal(
    table: &[Process],
    root: u32,
    victims: &[u32],
    caller: &Location<'_>,
) -> Option<String> {
    tmp_root()?;
    let (victim, refusal) =
        test_guard::judge_tree(table, std::process::id(), victims, &read_spawned())?;
    Some(refuse(table, victim, Some(root), refusal, caller))
}

/// Why a destructive host command is refused, when this process runs under a test runner; the refusal is logged.
/// Call it only for a command the host's guard watches. `None` lets it through.
#[must_use]
pub fn host_refusal(host: &str, command: &str, why: &str, caller: &Location<'_>) -> Option<String> {
    tmp_root()?;
    let table = read_table();
    if !test_guard::under_test(&table, std::process::id(), &read_spawned()) {
        return None;
    }
    let what = format!("{host} {command}");
    log_refusal(&table, &what, why, caller);
    Some(format!("refused under test: `{what}`: {why}"))
}

/// Records a program a test started detached, so a later kill of it is allowed although its parent may have ended.
/// Outside a test runner it records nothing.
pub fn record_spawn(pid: u32) {
    if tmp_root().is_none() {
        return;
    }
    let table = read_table();
    if !test_guard::under_test(&table, std::process::id(), &read_spawned()) {
        return;
    }
    if let Some(process) = table.iter().find(|process| process.pid == pid) {
        append(SPAWNED_LOG, &format!("{pid} {}\n", process.started));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_headers_and_other_lines_are_not_records() {
        let text = [
            "# run 2026-12-19T09:00:00Z pid=3 --quick",
            "99 1",
            "# run 2026-12-19T10:00:00Z pid=12 --quick",
            "12 345",
            "",
            "not a record",
            "7 8 9",
            "40 50",
        ]
        .join("\n");
        assert_eq!(
            parse_spawned(&text),
            [
                Spawned {
                    pid: 12,
                    started: 345
                },
                Spawned {
                    pid: 40,
                    started: 50
                }
            ]
        );
    }
}
