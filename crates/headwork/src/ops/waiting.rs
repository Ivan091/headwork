//! Sessions that wait on the user and run nothing else stop counting toward the In progress limit (`headwork_core::slots`).
//!
//! The hook that opens an ask (`AskUserQuestion`, a permission prompt) checks the session at once and marks it; the
//! session's next hook call clears the mark, since it works again. The tick checks every session with a waiting ask
//! again, so a background shell that ended while the dialog was open frees the slot then. When a mark frees a slot and
//! a task is queued, the queue runs.

use std::fmt;
use std::path::Path;

use anyhow::Result;
use headwork_adapters::proc;
use headwork_core::Actor;
use headwork_core::reap::Proc;
use headwork_core::slots::{WaitFacts, busy_shells, claude_of};
use headwork_store::{Store, TaskId};

use crate::home::Home;

/// What the slot check reads from the machine and starts on it; tests replace it.
pub trait SlotProbe: fmt::Debug {
    /// The machine's processes, with the parents the system recorded.
    fn processes(&self) -> Vec<Proc>;

    /// Every process with its CPU time and working folder, and whether Git Bash's own process list was read; what the
    /// tick's `reap` stage decides on. Without that list no shell counts as orphaned.
    fn snapshot(&self) -> (Vec<Proc>, bool) {
        (self.processes(), false)
    }

    /// Starts `headwork queue` detached, so a freed slot is taken without waiting for the tick.
    ///
    /// # Errors
    ///
    /// Fails when the program does not start.
    fn pump(&self) -> Result<()>;
}

/// The real machine.
#[derive(Debug, Clone, Copy)]
pub struct LiveSlots<'a> {
    /// The home folder the queue runs on.
    pub home: &'a Home,
    /// The `headwork` program.
    pub exe: &'a Path,
}

impl SlotProbe for LiveSlots<'_> {
    fn processes(&self) -> Vec<Proc> {
        proc::processes()
    }

    fn snapshot(&self) -> (Vec<Proc>, bool) {
        proc::snapshot()
    }

    fn pump(&self) -> Result<()> {
        use super::update::UpdateStarter;
        super::update::Detached {
            home: self.home,
            exe: self.exe,
        }
        .start(&["queue".to_owned()])
        .map(|_| ())
    }
}

/// A probe that reads the process table at most once per kind in its life: one pass of the tick, whose stages then share
/// one read.
#[derive(Debug)]
pub struct CachedSlots<'a> {
    inner: &'a dyn SlotProbe,
    processes: std::cell::OnceCell<Vec<Proc>>,
    snapshot: std::cell::OnceCell<(Vec<Proc>, bool)>,
}

impl<'a> CachedSlots<'a> {
    /// Wraps `inner`.
    #[must_use]
    pub const fn new(inner: &'a dyn SlotProbe) -> Self {
        Self {
            inner,
            processes: std::cell::OnceCell::new(),
            snapshot: std::cell::OnceCell::new(),
        }
    }
}

impl SlotProbe for CachedSlots<'_> {
    fn processes(&self) -> Vec<Proc> {
        self.processes
            .get_or_init(|| self.inner.processes())
            .clone()
    }

    fn snapshot(&self) -> (Vec<Proc>, bool) {
        self.snapshot.get_or_init(|| self.inner.snapshot()).clone()
    }

    fn pump(&self) -> Result<()> {
        self.inner.pump()
    }
}

/// One session to check.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    /// The Claude session id.
    pub session: &'a str,
    /// Its task.
    pub task: TaskId,
    /// Its `claude` process, when recorded; else the `claude` above this process, as for a hook.
    pub claude_pid: Option<u32>,
}

/// The facts of one session; `procs` is read only when the store alone does not settle it.
///
/// # Errors
///
/// Fails when the store fails.
pub fn facts(
    store: &Store,
    candidate: Candidate<'_>,
    procs: &dyn Fn() -> Vec<Proc>,
) -> Result<WaitFacts> {
    let facts = WaitFacts {
        waiting_ask: store.dialog_ask_waits(candidate.session)?,
        ..WaitFacts::default()
    };
    if !facts.waiting_ask {
        return Ok(facts);
    }
    let busy = busy_facts(
        store,
        candidate.task,
        candidate.session,
        candidate.claude_pid,
        procs,
    )?;
    Ok(WaitFacts {
        waiting_ask: true,
        ..busy
    })
}

/// What a session runs that the store alone shows, with `waiting_ask` and `shell_running` unset: the task's jobs and parts
/// and the session's background work.
///
/// # Errors
///
/// Fails when the store fails.
pub fn stored_busy_facts(store: &Store, task: TaskId, session: &str) -> Result<WaitFacts> {
    let (running_job, ungated_job) = super::jobs::running_job_gates(store, task)?;
    Ok(WaitFacts {
        running_job,
        ungated_job,
        live_part: store.live_parts(task)? > 0,
        background_work: store.turn_so_far(session)?.background,
        ..WaitFacts::default()
    })
}

/// What a session runs, with `waiting_ask` unset.
///
/// It reads [`stored_busy_facts`] and, when no job or background work shows, a shell of its `claude` (through `procs` only
/// then). A `claude` that cannot be found counts as running a shell.
///
/// # Errors
///
/// Fails when the store fails.
pub fn busy_facts(
    store: &Store,
    task: TaskId,
    session: &str,
    claude_pid: Option<u32>,
    procs: &dyn Fn() -> Vec<Proc>,
) -> Result<WaitFacts> {
    let mut facts = stored_busy_facts(store, task, session)?;
    let own = WaitFacts {
        live_part: false,
        ..facts
    };
    if own.runs_nothing() || own.runs_only_gated_jobs() {
        facts.shell_running = claude_runs_shell(&procs(), claude_pid) != Some(false);
    }
    Ok(facts)
}

/// Whether `claude` runs a shell of its own besides the one that leads to this process; `None` when none is found.
///
/// The `claude` is `claude_pid`, else the nearest one above this process. The tick and the `Stop` gate share it: the tick
/// counts an unknown `claude` as busy, the gate as idle.
#[must_use]
pub fn claude_runs_shell(procs: &[Proc], claude_pid: Option<u32>) -> Option<bool> {
    let own = std::process::id();
    claude_pid
        .or_else(|| claude_of(procs, own))
        .map(|claude| !busy_shells(procs, claude, own).is_empty())
}

/// Checks one session and sets or clears its mark. Returns whether it is marked now and the mark changed.
///
/// # Errors
///
/// Fails when the store fails.
pub fn check(
    store: &mut Store,
    candidate: Candidate<'_>,
    procs: &dyn Fn() -> Vec<Proc>,
    actor: Actor,
) -> Result<bool> {
    let frees = facts(store, candidate, procs)?.frees_slot();
    let changed = store.set_session_waiting(candidate.session, frees, actor)?;
    Ok(frees && changed)
}

/// Runs the queue in a process of its own when a slot was freed and a task waits for one; a failure to start it is
/// logged, never raised, since the tick runs the queue too.
///
/// # Errors
///
/// Fails when the store fails.
pub fn pump_if_queued(store: &Store, probe: &dyn SlotProbe, task: TaskId) -> Result<()> {
    if !store.has_queued()? {
        return Ok(());
    }
    let error = probe.pump().err().map(|error| format!("{error:#}"));
    store.append_event(
        Actor::Hook,
        Some(task),
        None,
        "queue-triggered",
        &serde_json::json!({ "by": "slot-freed", "error": error }),
    )?;
    Ok(())
}

/// What one run of [`recheck_all`] did.
#[derive(Debug, Default)]
pub struct Rechecked {
    /// How many sessions were newly marked.
    pub freed: u32,
    /// The tasks whose session could not be checked, with why; the others were checked all the same.
    pub errors: Vec<(TaskId, anyhow::Error)>,
}

/// Checks every running session that carries the mark or has an ask waiting in its dialog, reading the processes
/// once. One session's failure does not stop the others.
///
/// # Errors
///
/// Fails when the list of sessions cannot be read.
pub fn recheck_all(store: &mut Store, probe: &dyn SlotProbe, actor: Actor) -> Result<Rechecked> {
    let mut done = Rechecked::default();
    let candidates = store.waiting_candidates()?;
    if candidates.is_empty() {
        return Ok(done);
    }
    let snapshot = std::cell::OnceCell::new();
    let procs = || snapshot.get_or_init(|| probe.processes()).clone();
    for candidate in &candidates {
        let marked = check(
            store,
            Candidate {
                session: &candidate.session,
                task: candidate.task,
                claude_pid: candidate.claude_pid,
            },
            &procs,
            actor,
        );
        match marked {
            Ok(true) => done.freed = done.freed.saturating_add(1),
            Ok(false) => {}
            Err(error) => done.errors.push((candidate.task, error)),
        }
    }
    Ok(done)
}

/// A machine for tests: processes set by hand.
#[derive(Debug, Default)]
pub struct FakeSlots {
    procs: std::sync::Mutex<Vec<Proc>>,
}

impl FakeSlots {
    /// This process as a hook of a `claude` (pid [`FAKE_CLAUDE`]) that runs a shell of its own when `shell` is set.
    #[must_use]
    pub fn hook_of_claude(shell: bool) -> Self {
        let fake = Self::default();
        fake.set_shell(shell);
        fake
    }

    /// Starts or ends the `claude`'s own shell.
    pub fn set_shell(&self, shell: bool) {
        let own = std::process::id();
        let proc = |pid, parent, image: &str| Proc {
            pid,
            parent: Some(parent),
            image: image.to_owned(),
            started: 0,
            cpu_ms: 0,
            cwd: None,
        };
        let mut procs = vec![
            proc(FAKE_CLAUDE, 1, "claude.exe"),
            proc(FAKE_CLAUDE + 1, FAKE_CLAUDE, "bash.exe"),
            proc(own, FAKE_CLAUDE + 1, "headwork.exe"),
            proc(FAKE_CLAUDE + 2, FAKE_CLAUDE, "cmd.exe"),
        ];
        if shell {
            procs.push(proc(FAKE_CLAUDE + 3, FAKE_CLAUDE, "bash.exe"));
        }
        if let Ok(mut held) = self.procs.lock() {
            *held = procs;
        }
    }

    /// Replaces the machine's processes.
    pub fn set_processes(&self, procs: Vec<Proc>) {
        if let Ok(mut held) = self.procs.lock() {
            *held = procs;
        }
    }
}

/// The pid of the fake `claude`.
pub const FAKE_CLAUDE: u32 = 4_000_000_000;

impl SlotProbe for FakeSlots {
    fn processes(&self) -> Vec<Proc> {
        self.procs
            .lock()
            .map(|procs| procs.clone())
            .unwrap_or_default()
    }

    fn snapshot(&self) -> (Vec<Proc>, bool) {
        (self.processes(), true)
    }

    fn pump(&self) -> Result<()> {
        Ok(())
    }
}
