//! Process trees: start a program so that the tool owns everything it starts, ask whether a process lives, end a
//! whole tree.
//!
//! On Windows a child runs inside a Job Object with kill-on-close, so closing the job, or the death of the process
//! holding it, ends every descendant, except a detached program started with breakaway (`spawn_detached`). On unix
//! the child leads its own process group, and ending the group ends the tree.

use crate::spawn::Logged;
use std::io;
use std::panic::Location;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};

pub use headwork_core::process::{Liveness, ProcessIdentity, RecordedPid};
use headwork_core::test_guard::Process;

/// Why a process operation failed.
#[derive(Debug, thiserror::Error)]
pub enum ProcError {
    /// The program did not start.
    #[error("starting `{program}`: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// Waiting for the child failed.
    #[error("waiting for process {pid}: {source}")]
    Wait {
        /// The child's process id.
        pid: u32,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// A system tool such as `taskkill` or `kill` did not run.
    #[error("running `{tool}`: {source}")]
    Tool {
        /// The tool.
        tool: &'static str,
        /// The OS error.
        #[source]
        source: io::Error,
    },
    /// The interrupt handler could not be installed.
    #[error("ignoring Ctrl+C: {0}")]
    Interrupts(String),
    /// A process under a test runner asked to end a process that is not its to end (see [`crate::test_guard`]).
    #[error("{0}")]
    Refused(String),
}

#[track_caller]
fn guard(pid: u32) -> Result<(), ProcError> {
    crate::test_guard::kill_refusal(pid, Location::caller())
        .map_or(Ok(()), |why| Err(ProcError::Refused(why)))
}

/// Refuses the whole kill of the tree of `root` when the test guard refuses any one of `victims`.
fn tree_guard(root: u32, victims: &[u32], caller: &Location<'_>) -> Result<(), ProcError> {
    crate::test_guard::tree_refusal(root, victims, caller)
        .map_or(Ok(()), |why| Err(ProcError::Refused(why)))
}

/// Whether `pid` is a Zellij server, which no kill may end (see [`headwork_core::test_guard::is_zellij_server`]); its
/// command line is read only when its image is `zellij`.
fn is_zellij_server(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let zellij = system.process(pid).is_some_and(|process| {
        headwork_core::reap::stem(&process.name().to_string_lossy()) == "zellij"
    });
    if !zellij {
        return false;
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        false,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    system.process(pid).is_some_and(|process| {
        headwork_core::test_guard::is_zellij_server(&Process {
            pid: pid.as_u32(),
            parent: None,
            image: process.name().to_string_lossy().into_owned(),
            started: process.start_time(),
            argv: process
                .cmd()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
        })
    })
}

/// Ends the tree of `pid` unless `pid` is a Zellij server, which is left running and logged.
fn end_tree(pid: u32, caller: &Location<'_>) -> Result<bool, ProcError> {
    if is_zellij_server(pid) {
        crate::host_close_log::spared_server(caller, pid, pid);
        return Ok(false);
    }
    imp::kill_tree(pid, caller)
}

/// How the tool holds a child's tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ownership {
    /// A Windows Job Object with kill-on-close.
    Job,
    /// A unix process group led by the child.
    ProcessGroup,
    /// Not owned; the reason says why. The child still runs.
    Unowned(String),
}

/// A child process whose whole tree the tool owns.
#[derive(Debug)]
pub struct OwnedChild {
    child: Child,
    tree: imp::Tree,
    ownership: Ownership,
}

impl OwnedChild {
    /// Starts `command` inside a new tree it cannot leave.
    ///
    /// The tree is joined right after the start, so a grandchild started in the first instant may escape it; `claude`
    /// takes far longer than that before it starts anything.
    ///
    /// # Errors
    ///
    /// Returns [`ProcError::Spawn`] when the program does not start. Failing to own the tree is not an error; it is
    /// reported by [`OwnedChild::ownership`].
    pub fn spawn(command: &mut Command) -> Result<Self, ProcError> {
        imp::prepare(command);
        let child = command.spawn_logged().map_err(|source| ProcError::Spawn {
            program: command.get_program().to_string_lossy().into_owned(),
            source,
        })?;
        let (tree, ownership) = imp::adopt(&child);
        Ok(Self {
            child,
            tree,
            ownership,
        })
    }

    /// The child's process id.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// How the tree is held.
    #[must_use]
    pub const fn ownership(&self) -> &Ownership {
        &self.ownership
    }

    /// Waits for the child to exit, then ends whatever is left of its tree.
    ///
    /// # Errors
    ///
    /// Returns [`ProcError::Wait`] when waiting fails; the tree is ended anyway.
    pub fn wait(mut self) -> Result<ExitStatus, ProcError> {
        let pid = self.child.id();
        let status = self
            .child
            .wait()
            .map_err(|source| ProcError::Wait { pid, source });
        imp::end(self.tree);
        status
    }
}

/// Starts `command` outside every job, so it outlives the pane and the tree that started it; returns its pid.
///
/// Nothing waits for it. On Windows it gets a hidden console of its own (`CREATE_NO_WINDOW`), so the console programs
/// it runs (`tasklist`, `git`) open no window, which they would without any console (`DETACHED_PROCESS`).
///
/// On Windows it asks to leave the enclosing jobs; when a job forbids that it starts inside them, and the reason is
/// returned beside the pid.
///
/// # Errors
///
/// Returns [`ProcError::Spawn`] when the program does not start.
pub fn spawn_detached(command: &mut Command) -> Result<(u32, Option<String>), ProcError> {
    spawn_detached_to(
        command,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
}

/// Like [`spawn_detached`], with the program's output going to `stdout` and `stderr`, such as a log file.
///
/// # Errors
///
/// Returns [`ProcError::Spawn`] when the program does not start.
pub fn spawn_detached_to(
    command: &mut Command,
    stdout: std::process::Stdio,
    stderr: std::process::Stdio,
) -> Result<(u32, Option<String>), ProcError> {
    let started = imp::spawn_detached(command, stdout, stderr)?;
    crate::test_guard::record_spawn(started.0);
    Ok(started)
}

/// Ends the process `pid` and all its descendants.
///
/// Returns `false` when no such process was running.
///
/// On Windows a descendant is a process whose recorded parent is in the tree and that started no earlier than that
/// parent ([`headwork_core::test_guard::descendants`]): Windows keeps a dead parent's pid, and a program that reused
/// it would otherwise adopt every orphan of the old one (#909).
///
/// A Zellij server is never ended: not as `pid`, and on Windows not inside the tree either, where it is left running
/// with everything under it. Each one left is a line in `host-closes.log`.
///
/// Under a test runner every process of the tree is judged; when one does not descend from the runner, or is an
/// ancestor of this one, nothing is ended.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run, and [`ProcError::Refused`] when the test guard
/// refuses a process of the tree.
#[track_caller]
pub fn kill_tree(pid: u32) -> Result<bool, ProcError> {
    end_tree(pid, Location::caller())
}

/// Whether a process with this id runs.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run.
pub fn is_alive(pid: u32) -> Result<bool, ProcError> {
    imp::is_alive(pid)
}

/// The image name and start time of the process with this id, or `None` when none runs.
#[must_use]
pub fn identify(pid: u32) -> Option<ProcessIdentity> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(pid).map(|process| ProcessIdentity {
        image: process.name().to_string_lossy().into_owned(),
        started: process.start_time(),
    })
}

/// What runs under a recorded pid now, judged against the identity recorded with it (see [`headwork_core::process`]).
#[must_use]
pub fn liveness(pid: u32, recorded: Option<&ProcessIdentity>, argv: &[String]) -> Liveness {
    headwork_core::process::judge(recorded, argv, identify(pid))
}

/// What runs under a session's recorded pid now, judged against what was recorded with it (see
/// [`RecordedPid::judge`]).
#[must_use]
pub fn recorded_liveness(record: &RecordedPid) -> Liveness {
    record.judge(identify(record.pid))
}

/// Ends the process tree of a session's recorded pid while the pid still names the recorded process, and never a
/// program that took the pid over; returns what ran under the pid before.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run, and [`ProcError::Refused`] when the test guard
/// refuses the target (see [`kill_tree`]).
#[track_caller]
pub fn end_recorded_tree(record: &RecordedPid) -> Result<Liveness, ProcError> {
    let now = recorded_liveness(record);
    if now.is_alive() {
        end_tree(record.pid, Location::caller())?;
    }
    Ok(now)
}

/// Every running process as `headwork reap` judges them, and whether Git Bash's process list was read.
///
/// A Git Bash process gets its Git Bash parent (see [`git_bash_parents`]); every other process, and a Git Bash
/// process whose Git Bash parent is not a Git Bash process, keeps the parent the system recorded. On unix each process
/// carries its working folder, by which `reap` knows an adopted orphan's task.
#[must_use]
pub fn snapshot() -> (Vec<headwork_core::reap::Proc>, bool) {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    let kind = ProcessRefreshKind::nothing().with_cpu();
    let kind = if cfg!(unix) {
        kind.with_cwd(UpdateKind::Always)
    } else {
        kind.with_exe(UpdateKind::OnlyIfNotSet)
    };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    let shells = if has_orphaned_msys_shell(&system) {
        git_bash_parents()
    } else {
        Some(std::collections::HashMap::new())
    };
    let procs = system
        .processes()
        .values()
        .map(|process| {
            let pid = process.pid().as_u32();
            let recorded = process.parent().map(sysinfo::Pid::as_u32);
            headwork_core::reap::Proc {
                pid,
                parent: shells
                    .as_ref()
                    .and_then(|shells| shells.get(&pid).copied().flatten())
                    .or(recorded),
                image: process.name().to_string_lossy().into_owned(),
                started: process.start_time(),
                cpu_ms: process.accumulated_cpu_time(),
                cwd: process.cwd().map(|cwd| cwd.to_string_lossy().into_owned()),
            }
        })
        .collect();
    (procs, shells.is_some())
}

/// Whether a Git Bash (MSYS) process runs whose recorded parent is gone: the case Git Bash's own process table repairs
/// (see [`git_bash_parents`]). Only Windows has such processes.
fn has_orphaned_msys_shell(system: &sysinfo::System) -> bool {
    cfg!(windows)
        && system.processes().values().any(|process| {
            let orphaned = process
                .parent()
                .is_none_or(|parent| system.process(parent).is_none());
            orphaned && process.exe().is_some_and(is_msys_exe)
        })
}

/// Whether `exe` is a program of Git for Windows' MSYS tree (`usr/bin`, `bin`).
fn is_msys_exe(exe: &Path) -> bool {
    let text = exe.to_string_lossy().to_lowercase().replace('\\', "/");
    ["/git/usr/bin/", "/git/bin/", "/msys64/usr/bin/"]
        .iter()
        .any(|part| text.contains(part))
}

/// Every running process with its arguments and working folder, as `headwork restart` judges them.
#[must_use]
pub fn seen_snapshot() -> Vec<headwork_core::restart::Seen> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new();
    let kind = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_cwd(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    system
        .processes()
        .values()
        .map(|process| headwork_core::restart::Seen {
            pid: process.pid().as_u32(),
            parent: process.parent().map(sysinfo::Pid::as_u32),
            image: process.name().to_string_lossy().into_owned(),
            args: process
                .cmd()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
            cwd: process.cwd().map(|cwd| cwd.to_string_lossy().into_owned()),
        })
        .collect()
}

/// Where Git Bash's `ps` may be when it is not on `PATH`, as for a scheduled task.
const GIT_BASH_PS: [&str; 3] = [
    "ps",
    "C:/Program Files/Git/usr/bin/ps.exe",
    "C:/Program Files (x86)/Git/usr/bin/ps.exe",
];

/// Git Bash's own parent links, by Windows pid; `None` when Git Bash's `ps` cannot be run.
///
/// Each Git Bash process maps to the Windows pid of its Git Bash parent, or to `None` when that parent is not a Git
/// Bash process (it started from a Windows program, or its parent ended).
///
/// Git Bash's `fork` and `exec` start a shell from a Windows process that exits at once, so the parent Windows
/// records is gone while the shell's real parent still runs.
///
/// Elsewhere the system's parents are right, and the map is empty.
#[must_use]
pub fn git_bash_parents() -> Option<std::collections::HashMap<u32, Option<u32>>> {
    if !cfg!(windows) {
        return Some(std::collections::HashMap::new());
    }
    GIT_BASH_PS.iter().find_map(|program| {
        let output = Command::new(program).arg("-el").output_logged().ok()?;
        output
            .status
            .success()
            .then(|| parse_git_bash_ps(&String::from_utf8_lossy(&output.stdout)))
    })
}

/// The Git Bash (MSYS) pids of the running Git Bash processes, as a script's `$$` names itself; `None` when Git Bash's
/// `ps` cannot be run. Only Windows has such pids: elsewhere a script's pid is the system's.
#[must_use]
pub fn git_bash_pids() -> Option<std::collections::HashSet<u32>> {
    if !cfg!(windows) {
        return None;
    }
    GIT_BASH_PS.iter().find_map(|program| {
        let output = Command::new(program)
            .arg("-el")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output_logged()
            .ok()?;
        output
            .status
            .success()
            .then(|| parse_git_bash_pids(&String::from_utf8_lossy(&output.stdout)))
    })
}

/// The `PID` column of Git Bash's `ps -el`, each line perhaps led by a status letter.
#[must_use]
pub fn parse_git_bash_pids(text: &str) -> std::collections::HashSet<u32> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().peekable();
            if fields.peek()?.parse::<u32>().is_err() {
                fields.next();
            }
            fields.next()?.parse().ok()
        })
        .collect()
}

/// Reads `ps -el` of Git Bash: `PID PPID PGID WINPID TTY UID STIME COMMAND`, a line perhaps led by a status letter.
#[must_use]
pub fn parse_git_bash_ps(text: &str) -> std::collections::HashMap<u32, Option<u32>> {
    let rows: Vec<(u32, u32, u32)> = text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().peekable();
            if fields.peek()?.parse::<u32>().is_err() {
                fields.next();
            }
            let own = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let _group: u32 = fields.next()?.parse().ok()?;
            let windows = fields.next()?.parse().ok()?;
            Some((own, parent, windows))
        })
        .collect();
    let windows: std::collections::HashMap<u32, u32> = rows
        .iter()
        .map(|&(own, _, windows)| (own, windows))
        .collect();
    rows.iter()
        .map(|&(_, parent, own)| (own, windows.get(&parent).copied()))
        .collect()
}

/// Ends the one process `pid`, not its descendants, and only while it is still the process `expected` names; a pid
/// another program took since is left alone.
///
/// Returns `false` when it no longer ran, or ran as another program, or is a Zellij server, which is never ended (it
/// is logged to `host-closes.log`).
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run, and [`ProcError::Refused`] when the test guard
/// refuses the target (see [`kill_tree`]).
#[track_caller]
pub fn kill_one(pid: u32, expected: &ProcessIdentity) -> Result<bool, ProcError> {
    if !headwork_core::process::judge(Some(expected), &[], identify(pid)).is_alive() {
        return Ok(false);
    }
    if is_zellij_server(pid) {
        crate::host_close_log::spared_server(Location::caller(), pid, pid);
        return Ok(false);
    }
    guard(pid)?;
    imp::kill_one(pid)
}

/// The ids of the processes running a program image, such as `claude.exe` on Windows or `claude` elsewhere.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run.
pub fn pids_named(image: &str) -> Result<Vec<u32>, ProcError> {
    imp::pids_named(image)
}

/// Makes this process ignore Ctrl+C and Ctrl+Break, so that an interrupt typed into a pane reaches the program in it
/// and does not end the launcher that owns the program's tree.
///
/// # Errors
///
/// Returns [`ProcError::Interrupts`] when the handler cannot be installed.
pub fn ignore_interrupts() -> Result<(), ProcError> {
    ctrlc::set_handler(|| {}).map_err(|error| ProcError::Interrupts(error.to_string()))
}

#[cfg(windows)]
mod imp {
    use std::os::windows::io::AsRawHandle;
    use std::process::{Child, Command};

    use crate::spawn::Logged;

    use std::panic::Location;

    use win32job::{ExtendedLimitInfo, Job};

    use super::{Ownership, ProcError, Process};

    /// The job holding the tree; closing it ends every process in it.
    pub(super) type Tree = Option<Job>;

    pub(super) const fn prepare(_command: &mut Command) {}

    pub(super) fn adopt(child: &Child) -> (Tree, Ownership) {
        match job_for(child) {
            Ok(job) => (Some(job), Ownership::Job),
            Err(reason) => (None, Ownership::Unowned(reason)),
        }
    }

    /// A kill-on-close job that lets a process started with `CREATE_BREAKAWAY_FROM_JOB` leave it, so a detached
    /// program (`spawn_detached`, such as the `headwork update` a close starts) outlives the session that started it.
    fn job_for(child: &Child) -> Result<Job, String> {
        let mut info = ExtendedLimitInfo::new();
        info.limit_kill_on_job_close().limit_breakaway_ok();
        let job = Job::create_with_limit_info(&info).map_err(|error| error.to_string())?;
        let handle = isize::try_from(child.as_raw_handle().addr())
            .map_err(|_| "the process handle does not fit".to_owned())?;
        job.assign_process(handle)
            .map_err(|error| format!("assigning the job: {}", std::io::Error::from(error)))?;
        Ok(job)
    }

    pub(super) fn end(tree: Tree) {
        drop(tree);
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

    pub(super) fn spawn_detached(
        command: &mut Command,
        stdout: std::process::Stdio,
        stderr: std::process::Stdio,
    ) -> Result<(u32, Option<String>), ProcError> {
        use std::os::windows::process::CommandExt;
        let program = command.get_program().to_string_lossy().into_owned();
        command
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        command.creation_flags(
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
        );
        match command.spawn_logged() {
            Ok(child) => Ok((child.id(), None)),
            Err(breakaway) => {
                command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
                let child = command
                    .spawn_logged()
                    .map_err(|source| ProcError::Spawn { program, source })?;
                Ok((
                    child.id(),
                    Some(format!("could not leave the job: {breakaway}")),
                ))
            }
        }
    }

    /// Every process with its parent and start time; the command line only for `zellij` images, which is all
    /// [`headwork_core::test_guard::tree_plan`] reads it for.
    fn table(system: &mut sysinfo::System) -> Vec<Process> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        let zellij: Vec<Pid> = system
            .processes()
            .values()
            .filter(|process| {
                headwork_core::reap::stem(&process.name().to_string_lossy()) == "zellij"
            })
            .map(sysinfo::Process::pid)
            .collect();
        if !zellij.is_empty() {
            system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&zellij),
                false,
                ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
            );
        }
        system
            .processes()
            .values()
            .map(|process| Process {
                pid: process.pid().as_u32(),
                parent: process.parent().map(Pid::as_u32),
                image: process.name().to_string_lossy().into_owned(),
                started: process.start_time(),
                argv: process
                    .cmd()
                    .iter()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect(),
            })
            .collect()
    }

    pub(super) fn kill_tree(pid: u32, caller: &Location<'_>) -> Result<bool, ProcError> {
        let mut system = sysinfo::System::new();
        let table = table(&mut system);
        end_planned(
            &table,
            pid,
            |victims| super::tree_guard(pid, victims, caller),
            |server| crate::host_close_log::spared_server(caller, pid, server),
            |victim| {
                system
                    .process(sysinfo::Pid::from_u32(victim))
                    .is_some_and(sysinfo::Process::kill)
            },
        )
    }

    /// Ends the tree of `root` in `table` as [`headwork_core::test_guard::tree_plan`] finds it, deepest first: `spare`
    /// hears of each Zellij server left out, `guard` sees every victim (root first) and may refuse the whole kill
    /// before anything ends, and `kill` ends one process. Returns `false` when `root` is not in the table or nothing
    /// was ended.
    pub(super) fn end_planned(
        table: &[Process],
        root: u32,
        guard: impl FnOnce(&[u32]) -> Result<(), ProcError>,
        mut spare: impl FnMut(u32),
        mut kill: impl FnMut(u32) -> bool,
    ) -> Result<bool, ProcError> {
        let plan = headwork_core::test_guard::tree_plan(table, root);
        for server in &plan.spared {
            spare(server.pid);
        }
        let victims: Vec<u32> = plan.victims.iter().map(|process| process.pid).collect();
        if victims.is_empty() {
            return Ok(false);
        }
        guard(&victims)?;
        let mut ended = false;
        for victim in victims.iter().rev() {
            ended |= kill(*victim);
        }
        Ok(ended)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the unix module"
    )]
    pub(super) fn kill_one(pid: u32) -> Result<bool, ProcError> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        Ok(system.process(pid).is_some_and(sysinfo::Process::kill))
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the unix module"
    )]
    pub(super) fn is_alive(pid: u32) -> Result<bool, ProcError> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        Ok(system.process(pid).is_some())
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the unix module"
    )]
    pub(super) fn pids_named(image: &str) -> Result<Vec<u32>, ProcError> {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        Ok(system
            .processes()
            .values()
            .filter(|process| process.name().to_string_lossy().eq_ignore_ascii_case(image))
            .map(|process| process.pid().as_u32())
            .collect())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn row(pid: u32, parent: u32, image: &str, started: u64, argv: &[&str]) -> Process {
            Process {
                pid,
                parent: Some(parent),
                image: image.to_owned(),
                started,
                argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            }
        }

        /// Root 50 took the pid of a `zellij attach -b` that ended long ago: the server it started, an older shell
        /// with the same dead parent, and the server's pane all still record 50 or the server as their parent.
        fn table() -> Vec<Process> {
            vec![
                row(
                    60,
                    50,
                    "zellij.exe",
                    101,
                    &["zellij", "--server", "C:/s/headwork-control"],
                ),
                row(61, 60, "bash.exe", 102, &["bash"]),
                row(62, 50, "explorer.exe", 103, &[]),
                row(50, 1, "conhost.exe", 900, &[]),
                row(51, 50, "git.exe", 901, &[]),
                row(
                    52,
                    51,
                    "zellij.exe",
                    902,
                    &["zellij", "--server", "C:/s/hw-test-x"],
                ),
                row(53, 52, "bash.exe", 903, &[]),
            ]
        }

        #[test]
        fn an_older_process_recording_the_root_as_parent_is_not_ended() {
            let mut judged = Vec::new();
            let mut spared = Vec::new();
            let mut killed = Vec::new();
            let ended = end_planned(
                &table(),
                50,
                |victims| {
                    judged.extend_from_slice(victims);
                    Ok(())
                },
                |server| spared.push(server),
                |victim| {
                    killed.push(victim);
                    true
                },
            );
            assert!(matches!(ended, Ok(true)), "{ended:?}");
            assert_eq!(
                judged,
                [50, 51],
                "the guard sees the whole tree, root first"
            );
            assert_eq!(
                killed,
                [51, 50],
                "deepest first, without 60, 61 and 62, which predate 50"
            );
            assert_eq!(spared, [52], "a real child server is left with its pane 53");
        }

        #[test]
        fn a_refusal_ends_nothing() {
            let mut killed = Vec::new();
            let ended = end_planned(
                &table(),
                50,
                |_| Err(ProcError::Refused("no".to_owned())),
                |_| {},
                |victim| {
                    killed.push(victim);
                    true
                },
            );
            assert!(matches!(ended, Err(ProcError::Refused(_))), "{ended:?}");
            assert!(killed.is_empty(), "{killed:?}");
            assert!(
                matches!(
                    end_planned(&table(), 7, |_| Ok(()), |_| {}, |_| true),
                    Ok(false)
                ),
                "a root that does not run ends nothing"
            );
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    use std::panic::Location;
    use std::process::{Child, Command};

    use crate::spawn::Logged;

    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};

    use super::{Ownership, ProcError};

    /// The process group id, which is the child's pid.
    pub(super) type Tree = u32;

    pub(super) fn prepare(command: &mut Command) {
        command.process_group(0);
    }

    /// Takes the child's group as the tree and, when this process holds the terminal, hands the terminal to that
    /// group: a group that is not the terminal's foreground group is stopped (`SIGTTIN`) when it reads its input, as
    /// `claude` does at once. The group is then continued, in case it read before the handover.
    pub(super) fn adopt(child: &Child) -> (Tree, Ownership) {
        let group = child.id();
        if let Some(pid) = pid_of(group) {
            hand_terminal(pid);
        }
        (group, Ownership::ProcessGroup)
    }

    fn hand_terminal(group: Pid) {
        let stdin = std::io::stdin();
        if !stdin.is_terminal() {
            return;
        }
        let ours = rustix::process::getpgrp();
        if rustix::termios::tcgetpgrp(&stdin).ok() != Some(ours) {
            return;
        }
        if rustix::termios::tcsetpgrp(&stdin, group).is_ok() {
            rustix::process::kill_process_group(group, Signal::CONT).ok();
        }
    }

    fn pid_of(pid: u32) -> Option<Pid> {
        i32::try_from(pid).ok().and_then(Pid::from_raw)
    }

    fn tool(error: Errno) -> ProcError {
        ProcError::Tool {
            tool: "kill",
            source: error.into(),
        }
    }

    pub(super) fn spawn_detached(
        command: &mut Command,
        stdout: std::process::Stdio,
        stderr: std::process::Stdio,
    ) -> Result<(u32, Option<String>), ProcError> {
        let program = command.get_program().to_string_lossy().into_owned();
        command
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0);
        let child = command
            .spawn_logged()
            .map_err(|source| ProcError::Spawn { program, source })?;
        Ok((child.id(), None))
    }

    pub(super) fn end(group: Tree) {
        if let Some(group) = pid_of(group) {
            rustix::process::kill_process_group(group, Signal::KILL).ok();
        }
    }

    /// The process and its descendants, by the parent links the system reports.
    fn descendants(pid: u32) -> Vec<u32> {
        let mut found = vec![pid];
        let links: Vec<(u32, u32)> = super::snapshot()
            .0
            .into_iter()
            .filter_map(|process| Some((process.pid, process.parent?)))
            .collect();
        let mut next = 0;
        while let Some(&parent) = found.get(next) {
            for &(child, of) in &links {
                if of == parent && !found.contains(&child) {
                    found.push(child);
                }
            }
            next += 1;
        }
        found
    }

    /// Ends the process, its group when it leads one, and every descendant: a child that was not started in a group
    /// of its own (a plain `Command::spawn`) is still ended with its tree. The test guard judges every descendant
    /// first.
    pub(super) fn kill_tree(pid: u32, caller: &Location<'_>) -> Result<bool, ProcError> {
        if !is_alive(pid)? {
            return Ok(false);
        }
        let Some(target) = pid_of(pid) else {
            return Ok(false);
        };
        let tree = descendants(pid);
        super::tree_guard(pid, &tree, caller)?;
        if rustix::process::getpgid(Some(target)).ok() == Some(target) {
            rustix::process::kill_process_group(target, Signal::KILL).ok();
        }
        for member in tree.into_iter().filter_map(pid_of) {
            match rustix::process::kill_process(member, Signal::KILL) {
                Ok(()) | Err(Errno::SRCH) => {}
                Err(error) => return Err(tool(error)),
            }
        }
        Ok(true)
    }

    pub(super) fn kill_one(pid: u32) -> Result<bool, ProcError> {
        let Some(target) = pid_of(pid) else {
            return Ok(false);
        };
        match rustix::process::kill_process(target, Signal::KILL) {
            Ok(()) => Ok(true),
            Err(Errno::SRCH) => Ok(false),
            Err(error) => Err(tool(error)),
        }
    }

    pub(super) fn pids_named(image: &str) -> Result<Vec<u32>, ProcError> {
        let output = Command::new("pgrep")
            .args(["-x", image])
            .output_logged()
            .map_err(|source| ProcError::Tool {
                tool: "pgrep",
                source,
            })?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect())
    }

    /// Whether the process runs. A zombie, which ended but was not yet waited for (a detached child no one waits
    /// on), does not.
    pub(super) fn is_alive(pid: u32) -> Result<bool, ProcError> {
        let Some(target) = pid_of(pid) else {
            return Ok(false);
        };
        match rustix::process::test_kill_process(target) {
            Ok(()) => Ok(!is_zombie(pid)),
            Err(Errno::SRCH) => Ok(false),
            Err(Errno::PERM) => Ok(true),
            Err(error) => Err(tool(error)),
        }
    }

    fn is_zombie(pid: u32) -> bool {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        system
            .process(pid)
            .is_none_or(|process| process.status() == ProcessStatus::Zombie)
    }
}

/// Every process with the parent the system recorded, without Git Bash's own links: fast enough for a hook. A program a
/// process started straight, as `claude` starts a shell, always names it as its parent.
#[must_use]
pub fn processes() -> Vec<headwork_core::reap::Proc> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system
        .processes()
        .values()
        .map(|process| headwork_core::reap::Proc {
            pid: process.pid().as_u32(),
            parent: process.parent().map(sysinfo::Pid::as_u32),
            image: process.name().to_string_lossy().into_owned(),
            started: process.start_time(),
            cpu_ms: 0,
            cwd: None,
        })
        .collect()
}
