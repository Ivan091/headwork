//! Process trees: start a program so that the tool owns everything it starts, ask whether a process lives, end a
//! whole tree.
//!
//! On Windows a child runs inside a Job Object with kill-on-close, so closing the job, or the death of the process
//! holding it, ends every descendant, except a detached program started with breakaway (`spawn_detached`). On unix
//! the child leads its own process group, and ending the group ends the tree.

use crate::spawn::Logged;
use crate::timed::{self, TimedError};
use std::io;
use std::panic::Location;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;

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
    /// A process kill was asked to end a Zellij server, which only Zellij's own `kill-session` ends (see
    /// [`headwork_core::kill_plan`]); it was left running and logged to `host-closes.log`.
    #[error("process {pid} is a Zellij server; a process kill never ends one")]
    ZellijServer {
        /// The server's process id.
        pid: u32,
    },
}

#[track_caller]
fn guard(pid: u32) -> Result<(), ProcError> {
    crate::test_guard::kill_refusal(pid, Location::caller())
        .map_or(Ok(()), |why| Err(ProcError::Refused(why)))
}

/// Whether a process table row names a `zellij` image, the only rows whose command line the kill plan reads.
fn is_zellij(process: &Process) -> bool {
    headwork_core::reap::stem(&process.image) == "zellij"
}

/// Ends the tree of `pid` as [`end_planned`] does, from one read of the process table that both the plan and the test
/// guard judge.
fn end_tree(pid: u32, caller: &Location<'_>) -> Result<bool, ProcError> {
    if !imp::is_alive(pid)? {
        return Ok(false);
    }
    let table = crate::test_guard::read_table_where(is_zellij);
    end_planned(
        &table,
        pid,
        |victims| {
            crate::test_guard::tree_refusal(&table, pid, victims, caller)
                .map_or(Ok(()), |why| Err(ProcError::Refused(why)))
        },
        |server| crate::host_close_log::spared_server(caller, pid, server),
        |victim| imp::kill_member(pid, victim),
    )
}

/// Ends the tree of `root` in `table` as [`headwork_core::kill_plan::tree_plan`] finds it, deepest first.
///
/// `guard` sees every victim, root first, and may refuse the whole kill before anything ends; `spare` then hears of
/// each Zellij server left out, and `kill` ends one process. Returns `false` when `root` is not in the table or nothing
/// was ended, and [`ProcError::ZellijServer`] when `root` is a Zellij server itself.
fn end_planned(
    table: &[Process],
    root: u32,
    guard: impl FnOnce(&[u32]) -> Result<(), ProcError>,
    mut spare: impl FnMut(u32),
    mut kill: impl FnMut(&Process) -> Result<bool, ProcError>,
) -> Result<bool, ProcError> {
    let plan = headwork_core::kill_plan::tree_plan(table, root);
    if plan.spared.iter().any(|server| server.pid == root) {
        spare(root);
        return Err(ProcError::ZellijServer { pid: root });
    }
    let victims: Vec<u32> = plan.victims.iter().map(|process| process.pid).collect();
    if victims.is_empty() {
        return Ok(false);
    }
    guard(&victims)?;
    for server in &plan.spared {
        spare(server.pid);
    }
    let mut ended = false;
    for victim in plan.victims.iter().rev() {
        ended |= kill(victim)?;
    }
    Ok(ended)
}

/// The row of `pid` with its command line when its image is `zellij`, for the check [`kill_one`] makes.
fn zellij_row(pid: u32) -> Option<Process> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    system.process(pid).map(|process| Process {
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
    spawn_detached_with(command, std::process::Stdio::null(), stdout, stderr)
}

/// Like [`spawn_detached_to`], with the program reading `stdin`, such as a file.
///
/// # Errors
///
/// Returns [`ProcError::Spawn`] when the program does not start.
pub fn spawn_detached_with(
    command: &mut Command,
    stdin: std::process::Stdio,
    stdout: std::process::Stdio,
    stderr: std::process::Stdio,
) -> Result<(u32, Option<String>), ProcError> {
    let started = imp::spawn_detached(command, stdin, stdout, stderr)?;
    crate::test_guard::record_spawn(started.0);
    Ok(started)
}

/// Whether `pid` may be a Zellij server, which no process kill ends.
#[must_use]
pub fn is_zellij_server(pid: u32) -> bool {
    zellij_row(pid).is_some_and(|row| headwork_core::kill_plan::may_be_zellij_server(&row))
}

/// Records a process of a job of a test home as a program the test started, since Git Bash may have lost its link to
/// the test; a job of any other home is left to the guard.
pub(crate) fn record_job_process(jobs_dir: &Path, pid: u32) {
    if crate::test_guard::tmp_root().is_some_and(|root| jobs_dir.starts_with(root)) {
        crate::test_guard::record_spawn(pid);
    }
}

/// `root` and its descendants with what tells each apart, by the parent links of Git Bash where Windows lost them.
#[must_use]
pub fn tree_of(root: u32) -> Vec<(u32, ProcessIdentity)> {
    let table: Vec<Process> = snapshot()
        .0
        .into_iter()
        .map(|process| Process {
            pid: process.pid,
            parent: process.parent,
            image: process.image,
            started: process.started,
            argv: Vec::new(),
        })
        .collect();
    headwork_core::kill_plan::descendants(&table, root)
        .into_iter()
        .filter_map(|process| Some((process.pid, identify(process.pid)?)))
        .collect()
}

/// Whether this process is `pid` or descends from it, so that ending the tree of `pid` would end the caller.
#[must_use]
pub fn runs_inside(pid: u32) -> bool {
    let table = crate::test_guard::read_table();
    headwork_core::test_guard::ancestry(&table, std::process::id())
        .iter()
        .any(|process| process.pid == pid)
}

/// Ends the process `pid` and all its descendants.
///
/// Returns `false` when no such process was running.
///
/// A descendant is a process whose recorded parent is in the tree and that started no earlier than that
/// parent ([`headwork_core::kill_plan::descendants`]): Windows keeps a dead parent's pid, and a program that reused
/// it would otherwise adopt every orphan of the old one (#909).
///
/// A Zellij server, or a `zellij` whose command line could not be read, is never ended: inside the tree it is left
/// running with everything under it. Each one left is a line in `host-closes.log`.
///
/// Under a test runner every process of the tree is judged; when one does not descend from the runner, or is an
/// ancestor of this one, nothing is ended.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run, [`ProcError::Refused`] when the test guard refuses a
/// process of the tree, and [`ProcError::ZellijServer`] when `pid` is a Zellij server.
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

/// The image name and start time of the process with this id, or `None` when none runs. A zombie, which ended but
/// was not yet waited for, does not run.
#[must_use]
pub fn identify(pid: u32) -> Option<ProcessIdentity> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    let mut wanted = ProcessRefreshKind::nothing();
    if cfg!(target_os = "linux") {
        wanted = wanted.with_exe(UpdateKind::Always);
    }
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, wanted);
    system
        .process(pid)
        .filter(|process| process.status() != ProcessStatus::Zombie)
        .map(|process| ProcessIdentity {
            image: full_image(process.name().to_string_lossy().into_owned(), process.exe()),
            started: process.start_time(),
        })
}

/// The bytes of a program name Linux keeps for a process.
const LINUX_NAME_BYTES: usize = 15;

/// The process name, completed from the file name of its program when Linux cut it off.
fn full_image(name: String, exe: Option<&Path>) -> String {
    if name.len() < LINUX_NAME_BYTES {
        return name;
    }
    exe.and_then(Path::file_name)
        .map(|file| file.to_string_lossy())
        .map(|file| file.trim_end_matches(" (deleted)").to_owned())
        .filter(|file| file.starts_with(&name))
        .unwrap_or(name)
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
/// Returns [`ProcError::Tool`] when the system tool cannot run, [`ProcError::Refused`] when the test guard refuses a
/// process of the tree, and [`ProcError::ZellijServer`] when the pid names a Zellij server (see [`kill_tree`]).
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

/// How long one `ps` of Git Bash may run before it is ended.
const PS_LIMIT: Duration = Duration::from_secs(10);

/// What the first of these commands that runs and succeeds prints; `None` when none does. A command still running after
/// `limit` is ended and no later one is tried, so the caller waits for one limit at most.
fn first_output(commands: impl IntoIterator<Item = Command>, limit: Duration) -> Option<String> {
    for mut command in commands {
        match timed::run(&mut command, limit) {
            Ok(ran) if ran.success() => return Some(ran.stdout),
            Err(TimedError::TimedOut { .. }) => return None,
            Ok(_) | Err(TimedError::Start { .. }) => {}
        }
    }
    None
}

/// What `ps -el` of Git Bash prints, from the first of [`GIT_BASH_PS`] that works.
fn git_bash_ps() -> Option<String> {
    let commands = GIT_BASH_PS.iter().map(|program| {
        let mut command = Command::new(program);
        command.arg("-el");
        command
    });
    first_output(commands, PS_LIMIT)
}

/// Git Bash's own parent links, by Windows pid; `None` when Git Bash's `ps` cannot be run or takes over 10 s.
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
    git_bash_ps().map(|text| parse_git_bash_ps(&text))
}

/// The Git Bash (MSYS) pids of the running Git Bash processes, as a script's `$$` names itself.
///
/// `None` when Git Bash's `ps` cannot be run or takes over 10 s. Only Windows has such pids: elsewhere a script's pid is
/// the system's.
#[must_use]
pub fn git_bash_pids() -> Option<std::collections::HashSet<u32>> {
    if !cfg!(windows) {
        return None;
    }
    git_bash_ps().map(|text| parse_git_bash_pids(&text))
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
/// Returns `false` when it no longer ran, or ran as another program.
///
/// # Errors
///
/// Returns [`ProcError::Tool`] when the system tool cannot run, [`ProcError::Refused`] when the test guard refuses the
/// target (see [`kill_tree`]), and [`ProcError::ZellijServer`] when it is a Zellij server, which is left running and
/// logged to `host-closes.log`.
#[track_caller]
pub fn kill_one(pid: u32, expected: &ProcessIdentity) -> Result<bool, ProcError> {
    if !headwork_core::process::judge(Some(expected), &[], identify(pid)).is_alive() {
        return Ok(false);
    }
    if is_zellij_server(pid) {
        crate::host_close_log::spared_server(Location::caller(), pid, pid);
        return Err(ProcError::ZellijServer { pid });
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
        stdin: std::process::Stdio,
        stdout: std::process::Stdio,
        stderr: std::process::Stdio,
    ) -> Result<(u32, Option<String>), ProcError> {
        use std::os::windows::process::CommandExt;
        let program = command.get_program().to_string_lossy().into_owned();
        command.stdin(stdin).stdout(stdout).stderr(stderr);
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

    /// Ends one process of a planned tree while its pid still names the process planned (by its start time), and
    /// never a program that took the pid since.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the unix module"
    )]
    pub(super) fn kill_member(_root: u32, victim: &Process) -> Result<bool, ProcError> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(victim.pid);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        Ok(system.process(pid).is_some_and(|process| {
            process.start_time().abs_diff(victim.started) <= headwork_core::process::START_SLACK_S
                && process.kill()
        }))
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
}

#[cfg(unix)]
mod imp {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    use crate::spawn::Logged;

    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};

    use super::{Ownership, ProcError, Process};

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
        stdin: std::process::Stdio,
        stdout: std::process::Stdio,
        stderr: std::process::Stdio,
    ) -> Result<(u32, Option<String>), ProcError> {
        let program = command.get_program().to_string_lossy().into_owned();
        command
            .stdin(stdin)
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

    /// Ends one process of a planned tree; the root first takes its group with it when it leads one, so a child that
    /// was started in that group but is not in the plan ends too.
    pub(super) fn kill_member(root: u32, victim: &Process) -> Result<bool, ProcError> {
        let Some(target) = pid_of(victim.pid) else {
            return Ok(false);
        };
        if victim.pid == root && rustix::process::getpgid(Some(target)).ok() == Some(target) {
            rustix::process::kill_process_group(target, Signal::KILL).ok();
        }
        match rustix::process::kill_process(target, Signal::KILL) {
            Ok(()) => Ok(true),
            Err(Errno::SRCH) => Ok(victim.pid == root),
            Err(error) => Err(tool(error)),
        }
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

    /// Root 50 took the pid of a `zellij attach -b` that ended long ago: the server it started, an older shell with the
    /// same dead parent, and the server's pane all still record 50 or the server as their parent.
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
                "zellij",
                902,
                &["zellij", "--server", "/tmp/hw-test-x"],
            ),
            row(53, 52, "bash", 903, &[]),
            row(54, 51, "sh", 904, &[]),
        ]
    }

    /// A program that runs for half a minute.
    fn hanging() -> Command {
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "30", "127.0.0.1"])
        } else {
            ("sleep", &["30"])
        };
        let mut command = Command::new(program);
        command.args(args);
        command
    }

    /// A program that prints and succeeds at once.
    fn answering() -> Command {
        let mut command = Command::new("git");
        command.arg("--version");
        command
    }

    #[test]
    fn a_ps_that_hangs_ends_at_its_limit_and_no_later_one_is_tried() {
        let started = std::time::Instant::now();
        let printed = first_output([hanging(), answering()], Duration::from_millis(300));
        assert_eq!(printed, None, "unknown");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "ended at the limit, not at its own end: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_ps_that_does_not_start_leaves_the_next_one_to_answer() {
        let missing = Command::new("headwork-no-such-program");
        let printed = first_output([missing, answering()], Duration::from_secs(60));
        assert!(
            printed.is_some_and(|text| text.starts_with("git version")),
            "the second program answered"
        );
    }

    #[test]
    fn a_ps_that_fails_leaves_the_next_one_to_answer() {
        let mut failing = Command::new("git");
        failing.arg("--headwork-no-such-option");
        let printed = first_output([failing, answering()], Duration::from_secs(60));
        assert!(
            printed.is_some_and(|text| text.starts_with("git version")),
            "the second program answered"
        );
    }

    #[derive(Default)]
    struct Calls {
        judged: Vec<u32>,
        spared: Vec<u32>,
        killed: Vec<u32>,
    }

    fn run(
        root: u32,
        verdict: Result<(), ProcError>,
        killed: impl Fn(u32) -> bool,
    ) -> (Result<bool, ProcError>, Calls) {
        let calls = std::cell::RefCell::new(Calls::default());
        let ended = end_planned(
            &table(),
            root,
            |victims| {
                calls.borrow_mut().judged.extend_from_slice(victims);
                verdict
            },
            |server| calls.borrow_mut().spared.push(server),
            |victim| {
                calls.borrow_mut().killed.push(victim.pid);
                Ok(killed(victim.pid))
            },
        );
        (ended, calls.into_inner())
    }

    #[test]
    fn an_older_process_recording_the_root_as_parent_is_not_ended() {
        let (ended, calls) = run(50, Ok(()), |_| true);
        assert!(matches!(ended, Ok(true)), "{ended:?}");
        assert_eq!(
            calls.judged,
            [50, 51, 54],
            "the guard sees the whole tree, root first"
        );
        assert_eq!(
            calls.killed,
            [54, 51, 50],
            "deepest first, without 60, 61 and 62, which predate 50"
        );
        assert_eq!(
            calls.spared,
            [52],
            "a real child server is left with its pane 53"
        );
    }

    #[test]
    fn a_refusal_ends_and_spares_nothing() {
        let (ended, calls) = run(50, Err(ProcError::Refused("no".to_owned())), |_| true);
        assert!(matches!(ended, Err(ProcError::Refused(_))), "{ended:?}");
        assert!(
            calls.killed.is_empty() && calls.spared.is_empty(),
            "nothing happens before the guard says yes"
        );
    }

    #[test]
    fn a_server_root_is_an_error_and_a_missing_root_ends_nothing() {
        let (ended, calls) = run(60, Ok(()), |_| true);
        assert!(
            matches!(ended, Err(ProcError::ZellijServer { pid: 60 })),
            "{ended:?}"
        );
        assert_eq!(calls.spared, [60]);
        assert!(calls.judged.is_empty() && calls.killed.is_empty());
        let (ended, calls) = run(7, Ok(()), |_| true);
        assert!(matches!(ended, Ok(false)), "{ended:?}");
        assert!(calls.judged.is_empty() && calls.killed.is_empty());
    }

    #[test]
    fn the_result_says_whether_any_process_ended() {
        let (ended, calls) = run(50, Ok(()), |_| false);
        assert!(matches!(ended, Ok(false)), "{ended:?}");
        assert_eq!(calls.killed, [54, 51, 50], "every process is still tried");
        let (ended, _) = run(50, Ok(()), |pid| pid == 51);
        assert!(matches!(ended, Ok(true)), "{ended:?}");
    }
}

#[cfg(test)]
mod image_tests {
    use super::full_image;
    use std::path::Path;

    #[test]
    fn a_cut_name_is_completed_from_its_program_only() {
        let cases = [
            ("short", Some("/bin/shorter"), "short"),
            (
                "a_very_long_pro",
                Some("/opt/a_very_long_program"),
                "a_very_long_program",
            ),
            (
                "a_very_long_pro",
                Some("/opt/a_very_long_program (deleted)"),
                "a_very_long_program",
            ),
            ("a_very_long_pro", Some("/usr/bin/bash"), "a_very_long_pro"),
            ("a_very_long_pro", None, "a_very_long_pro"),
        ];
        for (name, exe, expected) in cases {
            assert_eq!(
                full_image(name.to_owned(), exe.map(Path::new)),
                expected,
                "{name} {exe:?}"
            );
        }
    }
}
