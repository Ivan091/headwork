//! `launch`: the process a pane runs (design section 3.1).
//!
//! It gives the session its identity through the environment, starts `claude` with the task's fixed session id,
//! name, model and permission mode inside a tree it owns, records both process ids, waits, and records the exit.
//! The plugin written to `<home>/plugin/` is loaded with `--plugin-dir`, and its `SessionStart` hook reports the session
//! as started.

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use headwork_adapters::proc::{self, OwnedChild, Ownership};
use headwork_adapters::runtime::{
    ClaudeLaunch, ENV_EXE, ENV_HOME, ENV_PLUGIN_DIR, ENV_ROLE, ENV_SESSION, ENV_TASK,
    force_hyperlink,
};
use headwork_core::exit_verdict::ExitVerdict;
use headwork_core::lifecycle::Trigger;
use headwork_core::{Actor, Config, MachineMode, Role, TaskState};
use headwork_store::{Launched, PrCommentRow, SessionRow, Store, Task, TaskId};

use super::lost::{self, LostCause};
use super::reload::{EVENT_BUILD, build_event};
use super::tick::EVENT_MACHINE_LOSS;
use super::{Env, close};
use crate::home::Home;

/// How a session starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// A new conversation with the brief.
    New,
    /// A new conversation starts from the brief and the recap, as every resume does.
    Fresh {
        /// The session was cut off, not parked.
        crash: bool,
    },
}

/// The first prompt of a session that has no pull request comments waiting.
#[must_use]
pub fn first_prompt(home: &Home, task: &Task, mode: StartMode) -> String {
    first_prompt_with(home, task, mode, &[])
}

/// The first prompt of a session, with a sentence naming the task's undelivered pull request `comments` when the session
/// comes back (resumed or started again); a new task has none.
#[must_use]
pub fn first_prompt_with(
    home: &Home,
    task: &Task,
    mode: StartMode,
    comments: &[PrCommentRow],
) -> String {
    let prompt = base_prompt(home, task, mode);
    let line = super::pr_comments::prompt_line(comments);
    if line.is_empty() || mode == StartMode::New {
        prompt
    } else {
        format!("{prompt} {line}")
    }
}

fn base_prompt(home: &Home, task: &Task, mode: StartMode) -> String {
    let handoff = super::slashed(&home.handoff_path(&task.name));
    let cause = |crash: bool| if crash { "crash" } else { "restart" };
    match mode {
        StartMode::New => format!(
            "You are the worker session {}. Read your brief at {} and carry it out.",
            task.name, task.brief_path
        ),
        StartMode::Fresh { crash } => format!(
            "You are the worker session {}, started again after a {} as a new session so your context is fresh. \
             Read your brief at {} and your recap at {handoff}: they hold everything the earlier session knew. \
             Continue where the recap says; if it names a question you had open, ask it again with AskUserQuestion.",
            task.name,
            cause(crash),
            task.brief_path
        ),
    }
}

/// The `claude` command for a task's session, with its identity in the environment.
///
/// It starts in the session's recorded permission mode (the one a resume brings back), else the task's. `exe` is the
/// `headwork` program the plugin's hooks call; the session loads the plugin written to `<home>/plugin/`.
///
/// # Errors
///
/// Fails when the project left the config or the task's folder is unknown.
pub fn claude_command(
    home: &Home,
    config: &Config,
    task: &Task,
    session: &SessionRow,
    dir: &Path,
    exe: &Path,
    mode: StartMode,
) -> Result<Command> {
    claude_command_with(home, config, task, session, (dir, exe), (mode, &[]))
}

/// [`claude_command`] whose first prompt also names the task's undelivered pull request `comments`.
///
/// # Errors
///
/// As [`claude_command`].
pub fn claude_command_with(
    home: &Home,
    config: &Config,
    task: &Task,
    session: &SessionRow,
    (dir, exe): (&Path, &Path),
    (mode, comments): (StartMode, &[PrCommentRow]),
) -> Result<Command> {
    config
        .project(task.project())
        .with_context(|| format!("project `{}` is not configured", task.project()))?;
    let name = session.rc_name.clone();
    let prompt = first_prompt_with(home, task, mode, comments);
    let plugin = super::plugin_files::load(home, exe)?;
    let argv = ClaudeLaunch {
        plugin_dir: plugin.flag(),
        settings: Some(&plugin.settings),
        session_id: &session.id,
        resume: false,
        name: &name,
        remote_control: true,
        model: Some(task.model),
        effort: task.effort,
        permission_mode: session.permission_mode.unwrap_or(task.permission_mode),
        prompt: &prompt,
    }
    .argv();
    let (program, rest) = argv.split_first().context("an empty argv")?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .current_dir(dir)
        .env(ENV_SESSION, &session.id)
        .env(ENV_ROLE, Role::Worker.as_str())
        .env(ENV_TASK, task.id.to_string())
        .env(ENV_HOME, home.root())
        .env(ENV_EXE, exe)
        .env(ENV_PLUGIN_DIR, &plugin.dir);
    force_hyperlink(&mut command);
    Ok(command)
}

/// [`claude_command_with`] for a session about to start: its prompt names the task's undelivered pull request comments
/// as the store holds them now.
///
/// # Errors
///
/// As [`claude_command`], and when the store cannot be read.
pub fn command_for(
    home: &Home,
    config: &Config,
    store: &Store,
    task: &Task,
    session: &SessionRow,
    placed: (&Path, &Path),
    mode: StartMode,
) -> Result<Command> {
    let comments = store.new_pr_comments(task.id)?;
    claude_command_with(home, config, task, session, placed, (mode, &comments))
}

/// Runs a task's session to its end and returns the exit code of `claude`.
///
/// # Errors
///
/// Fails when the store or config cannot be read, when `opened_for`, the session the pane was opened for, is no longer the
/// task's newest, or when `claude` does not start; the task then stays `spawning` until the tick looks for its session.
pub fn launch(
    home: &Home,
    id: TaskId,
    opened_for: Option<&str>,
    mode: StartMode,
) -> Result<Option<i32>> {
    let mut store = home.open_store()?;
    let task = store.task(id)?;
    let session = store.session_of(id)?.with_context(|| {
        format!(
            "task {} has no session; start it with `headwork spawn`",
            task.name
        )
    })?;
    refuse_superseded(&store, &task, opened_for.unwrap_or(&session.id))?;
    refuse_second_worker(home, &store, &task, &session)?;
    let config = home.load_config()?;
    std::env::set_current_dir(home.root())
        .with_context(|| format!("entering {}", home.root().display()))?;
    proc::ignore_interrupts()?;
    let started = start(home, &config, &mut store, &task, &session, mode);
    let child = match started {
        Ok(child) => child,
        Err(error) => {
            store.append_event(
                Actor::Worker,
                Some(id),
                Some(&session.id),
                "launch-error",
                &launch_error_data(&error),
            )?;
            return Err(error);
        }
    };
    drop(store);
    let status = child.wait();
    let code = status
        .as_ref()
        .ok()
        .and_then(std::process::ExitStatus::code);
    hand_exit(home, &session.id, Some(id), code)?;
    status?;
    Ok(code)
}

/// Refuses to run a session whose start was given up: the tick started the task again and `session` is no longer its
/// newest, or the task is failed or over. A pane that comes up late ends here and never becomes a second worker.
fn refuse_superseded(store: &Store, task: &Task, session: &str) -> Result<()> {
    let newest = store.session_of(task.id)?.map(|row| row.id);
    let state = store.task(task.id)?.state;
    let over = matches!(
        state,
        TaskState::Failed | TaskState::Dropped | TaskState::Closing | TaskState::Closed
    );
    if !over && newest.as_deref() == Some(session) {
        return Ok(());
    }
    store.append_event(
        Actor::Worker,
        Some(task.id),
        Some(session),
        "late-launch-refused",
        &serde_json::json!({ "newest_session": newest, "state": state }),
    )?;
    anyhow::bail!(
        "the start of session {session} was given up (task {} is {state}, its newest session is {}); this launcher does \
         not run it",
        task.name,
        newest.as_deref().unwrap_or("none")
    )
}

/// Refuses to start a worker when another session of the same task still has a process that runs as itself, and logs
/// `duplicate-launch-refused`, so a task never holds two live worker sessions.
fn refuse_second_worker(
    home: &Home,
    store: &Store,
    task: &Task,
    session: &SessionRow,
) -> Result<()> {
    let own = std::process::id();
    let Some(other) = running_other_session(home, store, task.id, own)? else {
        return Ok(());
    };
    store.append_event(
        Actor::Worker,
        Some(task.id),
        Some(&session.id),
        "duplicate-launch-refused",
        &serde_json::json!({
            "running_session": other.id,
            "launcher_pid": other.launcher_pid,
            "claude_pid": other.claude_pid,
        }),
    )?;
    anyhow::bail!(
        "task {} already has a running session {}; this launcher does not start a second one",
        task.name,
        other.id
    )
}

/// The first session of the task (this one included, for a launcher started twice) with a recorded process that still
/// runs as itself, apart from `own_pid`.
fn running_other_session(
    home: &Home,
    store: &Store,
    task: TaskId,
    own_pid: u32,
) -> Result<Option<SessionRow>> {
    Ok(store.sessions_of_task(task)?.into_iter().find(|other| {
        other
            .processes()
            .iter()
            .any(|record| record.pid != own_pid && super::session_procs::runs(home, record))
    }))
}

/// The data of a `launch-error` event: the error text, and `host_timeout` when the terminal host did not answer in time,
/// so the pane may exist though the launch failed.
pub(super) fn launch_error_data(error: &anyhow::Error) -> serde_json::Value {
    let host_timeout = error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<headwork_adapters::host::HostError>())
        .any(headwork_adapters::host::HostError::is_timeout);
    serde_json::json!({ "error": format!("{error:#}"), "host_timeout": host_timeout })
}

/// Has the installed build record the end of a session (`headwork exited`), so a launcher that has run for days
/// does not apply its own, older rules or meet a store schema it does not know. Only when that program cannot run
/// the command at all does the launcher do the work itself.
fn hand_exit(home: &Home, session: &str, task: Option<TaskId>, code: Option<i32>) -> Result<()> {
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let mut command = Command::new(&exe);
    command
        .args(["exited", "--session", session, "--launcher-pid"])
        .arg(std::process::id().to_string())
        .arg("--home")
        .arg(home.root());
    if let Some(task) = task {
        command.args(["--task", &task.to_string()]);
    }
    if let Some(code) = code {
        command.args(["--code", &code.to_string()]);
    }
    match command.status_logged() {
        Ok(status) if status.code() == Some(USAGE_ERROR) => {}
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => anyhow::bail!("`headwork exited` failed with {status}"),
        Err(_) => {}
    }
    exited(home, session, task, code, std::process::id())
}

/// How close together launcher-reported losses must be to count as one machine loss.
const LAUNCHER_LOSS_WINDOW_S: u64 = 10;

/// The exit code `clap` gives a command line it does not know.
const USAGE_ERROR: i32 = 2;

/// Records that a session's `claude` exited with `code`.
///
/// The session ends, a task whose session never got going stays `spawning`, a running one is interrupted, and a closing one is
/// handed to a detached finisher that waits for the launcher `launcher_pid` before it closes the pane.
///
/// # Errors
///
/// Fails when the store or config cannot be read or the finisher cannot start.
pub fn exited(
    home: &Home,
    session: &str,
    task: Option<TaskId>,
    code: Option<i32>,
    launcher_pid: u32,
) -> Result<()> {
    let mut store = home.open_store()?;
    let reason = store.last_session_end_reason(session)?;
    let verdict = ExitVerdict::of(code, reason.as_deref());
    store.session_exited(session, code, verdict.session_state())?;
    let Some(id) = task else {
        return Ok(());
    };
    let state = store.task(id)?.state;
    if lost::RUNNING.contains(&state) && store.machine_mode()? == MachineMode::Normal {
        let config = home.load_config()?;
        let host = super::host_for(home, &config)?;
        let exe = std::env::current_exe().context("finding the headwork program")?;
        let env = Env {
            home,
            config: &config,
            host: host.as_ref(),
            exe: &exe,
            actor: Actor::Worker,
        };
        let row = store
            .session(session)?
            .map(|(row, _)| row)
            .with_context(|| format!("session {session} is not in the store"))?;
        if lost::mark(&mut store, &env, id, &row, LostCause::Launcher)? {
            note_launcher_losses(&store)?;
        }
        return Ok(());
    }
    after_exit(&mut store, id)?;
    if store.task(id)?.state != TaskState::Closing {
        return Ok(());
    }
    let config = home.load_config()?;
    let host = super::host_for(home, &config)?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let env = Env {
        home,
        config: &config,
        host: host.as_ref(),
        exe: &exe,
        actor: Actor::Worker,
    };
    let placed = match store.session_of(id)? {
        Some(row) => row,
        None => store
            .session(session)?
            .map(|(row, _)| row)
            .with_context(|| format!("session {session} is not in the store"))?,
    };
    close::hand_off(&mut store, &env, id, &placed, launcher_pid)
}

fn start(
    home: &Home,
    config: &Config,
    store: &mut Store,
    task: &Task,
    session: &SessionRow,
    mode: StartMode,
) -> Result<OwnedChild> {
    let dir = if task.in_main {
        let project = config
            .project(task.project())
            .with_context(|| format!("project `{}` is not configured", task.project()))?;
        home.expand(&project.main)
    } else {
        let worktree = store
            .worktree_of(task.id)?
            .with_context(|| format!("task {} has no worktree", task.name))?;
        PathBuf::from(worktree.path)
    };
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let mut command = command_for(home, config, store, task, session, (&dir, &exe), mode)?;
    let child = OwnedChild::spawn(&mut command)?;
    let tree = match child.ownership() {
        Ownership::Job => "job".to_owned(),
        Ownership::ProcessGroup => "process-group".to_owned(),
        Ownership::Unowned(reason) => format!("unowned: {reason}"),
    };
    record_launch(store, &session.id, &child, &tree)?;
    record_build(store, Some(task.id), &session.id, &exe)?;
    if let Err(superseded) = refuse_superseded(store, task, &session.id) {
        end_orphan(home, store, task, &session.id)?;
        return Err(superseded.context("its claude was ended"));
    }
    Ok(child)
}

/// Ends the `claude` of a launch that was given up while it started, so no session runs untracked.
fn end_orphan(home: &Home, store: &Store, task: &Task, session: &str) -> Result<()> {
    let Some((row, _)) = store.session(session)? else {
        return Ok(());
    };
    let claude: Vec<_> = row.processes().into_iter().take(1).collect();
    super::session_procs::end(home, &claude)?.log(store, Actor::Worker, Some(task.id), session)?;
    Ok(())
}

/// Records both processes of a session with their identities, read right after `claude` started, so that every later
/// kill can tell them from programs that take their pids over.
pub(super) fn record_launch(
    store: &mut Store,
    session: &str,
    child: &OwnedChild,
    tree: &str,
) -> Result<()> {
    let launcher = std::process::id();
    let launcher_identity = proc::identify(launcher);
    let claude_identity = proc::identify(child.pid());
    store.session_launched_identified(
        session,
        Launched {
            pid: launcher,
            identity: launcher_identity.as_ref(),
        },
        Launched {
            pid: child.pid(),
            identity: claude_identity.as_ref(),
        },
        tree,
    )?;
    Ok(())
}

/// Records which build this launcher runs and which program its hooks and MCP server call ([`super::reload`]).
pub(super) fn record_build(
    store: &Store,
    task: Option<TaskId>,
    session: &str,
    exe: &Path,
) -> Result<()> {
    store.append_event(
        Actor::Worker,
        task,
        Some(session),
        EVENT_BUILD,
        &build_event(exe),
    )?;
    Ok(())
}

/// Logs a `machine-loss` when launchers reported at least two tasks lost within [`LAUNCHER_LOSS_WINDOW_S`] seconds,
/// unless one logged since the earliest of them already covers them.
fn note_launcher_losses(store: &Store) -> Result<()> {
    let lost = store.recent_process_lost(LAUNCHER_LOSS_WINDOW_S)?;
    let Some(&(_, earliest)) = lost.first() else {
        return Ok(());
    };
    if lost.len() < 2 {
        return Ok(());
    }
    if store
        .last_global_event(EVENT_MACHINE_LOSS)?
        .is_some_and(|(id, _)| id > earliest)
    {
        return Ok(());
    }
    store.append_event(
        Actor::Worker,
        None,
        None,
        EVENT_MACHINE_LOSS,
        &serde_json::json!({ "cause": "launchers-lost", "lost": lost.len(), "since_event": earliest - 1 }),
    )?;
    Ok(())
}

/// Moves a task whose `claude` exited on its own: a running one is interrupted. One whose session never got going stays
/// `spawning`, for the tick to start once more. Closing and closed tasks are left to `close`.
fn after_exit(store: &mut Store, id: TaskId) -> Result<()> {
    let task = store.task(id)?;
    let trigger = match task.state {
        TaskState::Working | TaskState::NeedsUser | TaskState::InReview | TaskState::Merged => {
            Trigger::ProcessLost {
                machine: store.machine_mode()?,
            }
        }
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Closing
        | TaskState::Closed
        | TaskState::Dropped
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => return Ok(()),
    };
    match store.transition(id, &trigger, Actor::Worker) {
        Ok(_) | Err(headwork_store::StoreError::Refused { .. }) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use headwork_adapters::host::HostError;

    use super::launch_error_data;

    #[test]
    fn a_host_timeout_behind_context_sets_the_flag() {
        let timed_out = HostError::TimedOut {
            command: "list-workspaces".to_owned(),
            message: "no reply".to_owned(),
        };
        let error = anyhow::Error::new(timed_out).context("opening the pane");
        let data = launch_error_data(&error);
        assert_eq!(data["host_timeout"], true, "{data}");
        assert!(
            data["error"]
                .as_str()
                .is_some_and(|text| text.contains("may still have completed")),
            "{data}"
        );
    }

    #[test]
    fn other_errors_leave_the_flag_off() {
        let failed = HostError::Failed {
            command: "list-workspaces".to_owned(),
            message: "boom".to_owned(),
        };
        let data = launch_error_data(&anyhow::Error::new(failed));
        assert_eq!(data["host_timeout"], false, "{data}");
        assert_eq!(
            launch_error_data(&anyhow::anyhow!("x"))["host_timeout"],
            false
        );
    }
}
