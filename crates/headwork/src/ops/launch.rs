//! `launch`: the process a pane runs (design section 3.1).
//!
//! It gives the session its identity through the environment, starts `claude` with the task's fixed session id,
//! name, model and permission mode inside a tree it owns, records both process ids, waits, and records the exit.
//! With the plugin configured (`hooks.plugin_dir`), its `SessionStart` hook reports the session as started; without
//! it, the launcher does so itself once `claude` runs.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use headwork_adapters::proc::{self, OwnedChild, Ownership};
use headwork_adapters::runtime::{
    ClaudeLaunch, ENV_EXE, ENV_HOME, ENV_ROLE, ENV_SESSION, ENV_TASK,
};
use headwork_core::lifecycle::{SessionFacts, Trigger};
use headwork_core::{Actor, Config, Role, TaskState};
use headwork_store::{Launched, SessionRow, Store, Task, TaskId};

use super::reload::{EVENT_BUILD, build_event};
use super::{Env, close};
use crate::home::Home;

/// How a session starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// A new conversation with the brief.
    New,
    /// The earlier conversation continues after a park or a crash.
    Resumed {
        /// The session was cut off, not parked.
        crash: bool,
    },
    /// A new conversation starts from the brief and the recap, as every resume does.
    Fresh {
        /// The session was cut off, not parked.
        crash: bool,
    },
}

/// The first prompt of a session.
#[must_use]
pub fn first_prompt(home: &Home, task: &Task, mode: StartMode) -> String {
    let handoff = super::slashed(&home.handoff_path(&task.name));
    let cause = |crash: bool| if crash { "crash" } else { "restart" };
    match mode {
        StartMode::New => format!(
            "You are the worker session {}. Read your brief at {} and carry it out.",
            task.name, task.brief_path
        ),
        StartMode::Resumed { crash } => format!(
            "Resumed after a {}. Read your recap at {handoff} and continue where it says; if it names a question \
             you had open, ask it again with AskUserQuestion.",
            cause(crash)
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
/// `headwork` program the plugin's hooks call; with `hooks.plugin_dir` set, the session loads that plugin.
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
    config
        .project(task.project())
        .with_context(|| format!("project `{}` is not configured", task.project()))?;
    let name = task.name.to_string();
    let prompt = first_prompt(home, task, mode);
    let plugin_dir = plugin_dir(home, config);
    let argv = ClaudeLaunch {
        plugin_dir: plugin_dir.as_deref(),
        session_id: &session.id,
        resume: matches!(mode, StartMode::Resumed { .. }),
        name: &name,
        remote_control: true,
        model: Some(task.model),
        effort: task.effort,
        permission_mode: session.permission_mode.unwrap_or(task.permission_mode),
        agent: None,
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
        .env(ENV_EXE, exe);
    Ok(command)
}

/// The plugin folder sessions load, expanded, when the config names one.
#[must_use]
pub fn plugin_dir(home: &Home, config: &Config) -> Option<String> {
    config
        .hooks
        .plugin_dir
        .as_deref()
        .map(|dir| super::slashed(&home.expand(dir)))
}

/// Whether a task's session loads the plugin, whose `SessionStart` hook then injects the rules: named by
/// `hooks.plugin_dir`, or enabled in the user's `settings.json`.
#[must_use]
pub fn plugin_loaded(home: &Home, config: &Config) -> bool {
    plugin_dir(home, config).is_some() || super::doctor::plugin_enabled_in(home.claude_dir())
}

/// Runs a task's session to its end and returns the exit code of `claude`.
///
/// # Errors
///
/// Fails when the store or config cannot be read; a `claude` that does not start moves the task to `failed` first.
pub fn launch(home: &Home, id: TaskId, mode: StartMode) -> Result<Option<i32>> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    let task = store.task(id)?;
    let session = store.session_of(id)?.with_context(|| {
        format!(
            "task {} has no session; start it with `headwork spawn`",
            task.name
        )
    })?;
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
            if task.state == TaskState::Spawning {
                store.transition(id, &Trigger::LaunchFailed, Actor::Worker)?;
            }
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
    match command.status() {
        Ok(status) if status.code() == Some(USAGE_ERROR) => {}
        Ok(status) if status.success() => return Ok(()),
        Ok(status) => anyhow::bail!("`headwork exited` failed with {status}"),
        Err(_) => {}
    }
    exited(home, session, task, code, std::process::id())
}

/// The exit code `clap` gives a command line it does not know.
const USAGE_ERROR: i32 = 2;

/// Records that a session's `claude` exited with `code`.
///
/// The session ends, a task whose session never got going fails, a running one is interrupted, and a closing one is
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
    store.session_ended(session, code)?;
    let Some(id) = task else {
        return Ok(());
    };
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
    let mut command = claude_command(home, config, task, session, &dir, &exe, mode)?;
    let child = OwnedChild::spawn(&mut command)?;
    let tree = match child.ownership() {
        Ownership::Job => "job".to_owned(),
        Ownership::ProcessGroup => "process-group".to_owned(),
        Ownership::Unowned(reason) => format!("unowned: {reason}"),
    };
    record_launch(store, &session.id, &child, &tree)?;
    record_build(store, Some(task.id), &session.id, &exe)?;
    if plugin_dir(home, config).is_some() {
        return Ok(child);
    }
    let facts = SessionFacts {
        session_matches: true,
        launcher_alive: true,
    };
    if let Err(error) = store.transition(task.id, &Trigger::SessionStarted(facts), Actor::Worker) {
        store.append_event(
            Actor::Worker,
            Some(task.id),
            Some(&session.id),
            "note",
            &serde_json::json!({ "start": error.to_string() }),
        )?;
    }
    Ok(child)
}

/// Records both processes of a session with their identities, read right after `claude` started, so that every later
/// kill can tell them from programs that take their pids over.
fn record_launch(store: &mut Store, session: &str, child: &OwnedChild, tree: &str) -> Result<()> {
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
fn record_build(store: &Store, task: Option<TaskId>, session: &str, exe: &Path) -> Result<()> {
    store.append_event(
        Actor::Worker,
        task,
        Some(session),
        EVENT_BUILD,
        &build_event(exe),
    )?;
    Ok(())
}

/// Moves a task whose `claude` exited on its own: a session that never got going fails, a running one is
/// interrupted. Closing and closed tasks are left to `close`.
fn after_exit(store: &mut Store, id: TaskId) -> Result<()> {
    let task = store.task(id)?;
    let trigger = match task.state {
        TaskState::Spawning => Trigger::LaunchFailed,
        TaskState::Working | TaskState::NeedsUser | TaskState::InReview | TaskState::Merged => {
            Trigger::ProcessLost {
                machine: store.machine_mode()?,
            }
        }
        TaskState::Queued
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

/// Where the orchestrator session comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorOrigin {
    /// A new session, recorded now.
    New,
    /// A session a resume recorded or brought back.
    Back {
        /// Its id.
        session: String,
        /// Continue its conversation; otherwise it is a new conversation that starts from the recap.
        resume: bool,
        /// The resume's summary, which holds the orchestrator's recap.
        summary: Option<String>,
    },
}

/// How the orchestrator session starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorStart {
    /// The session and Remote Control name of a new orchestrator; one brought back keeps its recorded name.
    pub name: String,
    /// The agent definition; none picks it with [`orchestrator_agent`].
    pub agent: Option<String>,
    /// The first prompt of a new orchestrator.
    pub prompt: String,
    /// The model; claude's own default (the user's settings) when absent.
    pub model: Option<headwork_core::Model>,
    /// The effort; claude's default when absent.
    pub effort: Option<headwork_core::Effort>,
    /// The permission mode.
    pub mode: headwork_core::PermissionMode,
    /// A new session, or one a resume brings back.
    pub origin: OrchestratorOrigin,
}

/// The first prompt of the orchestrator session.
#[must_use]
pub fn orchestrator_prompt(start: &OrchestratorStart) -> String {
    let OrchestratorOrigin::Back {
        resume, summary, ..
    } = &start.origin
    else {
        return start.prompt.clone();
    };
    let summary = summary.as_deref().map_or_else(String::new, |path| {
        format!(" Read the resume summary at {path}: what came back, and your recap.")
    });
    if *resume {
        format!(
            "Resumed after a restart.{summary} Continue where your recap says; if it names a question you had open, \
             ask it again with AskUserQuestion."
        )
    } else {
        format!(
            "You are the orchestrator session, started again after a restart as a new session so your context is \
             fresh. Read HANDOFF.md beside CLAUDE.md.{summary} It holds everything the earlier session knew. Continue \
             where the recap says; if it names a question you had open, ask it again with AskUserQuestion."
        )
    }
}

/// Why `headwork orchestrator` refuses while `[orchestrator] enabled` is false.
pub const ORCHESTRATOR_OFF: &str = "the orchestrator is off (`[orchestrator] enabled = false` in config.toml): make, \
     start and answer tickets in the dashboard (`headwork dash --open`, or its tailnet address on the phone); set \
     `enabled = true` to bring the orchestrator back";

/// Runs the orchestrator session in the current folder as a store session.
///
/// It gets its identity in the environment and returns the exit code of `claude`. The Remote Control name is
/// `start.name` (`orchestrator` by default) for a new session and the recorded one for a session brought back; the
/// agent is `start.agent`, else [`orchestrator_agent`]. The folder is recorded so a resume can start it there again,
/// and a new session records the host surface it runs in (the host's surface variable), so a park can ask it for its
/// recap; a session brought back gets its surface from the resume that placed it.
///
/// # Errors
///
/// Fails when the store or config cannot be read, the orchestrator is off ([`ORCHESTRATOR_OFF`]), a session to bring back
/// is unknown, or `claude` does not start.
pub fn launch_orchestrator(home: &Home, start: &OrchestratorStart) -> Result<Option<i32>> {
    let config = home.load_config()?;
    if !config.orchestrator.enabled {
        anyhow::bail!(ORCHESTRATOR_OFF);
    }
    let mut store = home.open_store()?;
    let (id, resume, name) = match &start.origin {
        OrchestratorOrigin::New => {
            let id = uuid::Uuid::new_v4().to_string();
            store.record_session(
                &headwork_store::NewSession {
                    id: id.clone(),
                    task_id: None,
                    role: Role::Orchestrator,
                    rc_name: start.name.clone(),
                    host: config.machine.host.as_str().to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )?;
            (id, false, start.name.clone())
        }
        OrchestratorOrigin::Back {
            session, resume, ..
        } => {
            let row = store
                .session(session)?
                .with_context(|| format!("orchestrator session {session} is not in the store"))?;
            (session.clone(), *resume, row.0.rc_name)
        }
    };
    let dir = std::env::current_dir().context("finding the current folder")?;
    store.set_session_dir(&id, &super::slashed(&dir))?;
    store.set_session_mode(&id, start.mode, Actor::User)?;
    if start.origin == OrchestratorOrigin::New
        && let Some(surface) = config
            .machine
            .host
            .surface_from_env(|name| std::env::var(name).ok())
    {
        store.set_session_surface(&id, &surface, Actor::User)?;
    }
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let _started = super::dash::ensure(&config.dash, home, &exe);
    let plugin_dir = plugin_dir(home, &config);
    let prompt = orchestrator_prompt(start);
    let agent = start.agent.clone().unwrap_or_else(|| {
        let claude_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map_or_else(|| home.expand("~/.claude"), PathBuf::from);
        orchestrator_agent(&claude_dir, &dir).to_owned()
    });
    let argv = ClaudeLaunch {
        plugin_dir: plugin_dir.as_deref(),
        session_id: &id,
        resume,
        name: &name,
        remote_control: true,
        model: start.model,
        effort: start.effort,
        permission_mode: start.mode,
        agent: Some(&agent),
        prompt: &prompt,
    }
    .argv();
    let (program, rest) = argv.split_first().context("an empty argv")?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .env(ENV_SESSION, &id)
        .env(ENV_ROLE, Role::Orchestrator.as_str())
        .env(ENV_HOME, home.root())
        .env(ENV_EXE, &exe);
    proc::ignore_interrupts()?;
    let child = OwnedChild::spawn(&mut command)?;
    let tree = match child.ownership() {
        Ownership::Job => "job".to_owned(),
        Ownership::ProcessGroup => "process-group".to_owned(),
        Ownership::Unowned(reason) => format!("unowned: {reason}"),
    };
    record_launch(&mut store, &id, &child, &tree)?;
    record_build(&store, None, &id, &exe)?;
    drop(store);
    let status = child.wait();
    let code = status
        .as_ref()
        .ok()
        .and_then(std::process::ExitStatus::code);
    hand_exit(home, &id, None, code)?;
    status?;
    Ok(code)
}

/// The agent definition the orchestrator runs: `orchestrator`, unless only the old `root` definition exists, in
/// `<claude_dir>/agents/root.md` with no `orchestrator.md` there or in `<dir>/.claude/agents`.
#[must_use]
pub fn orchestrator_agent(claude_dir: &Path, dir: &Path) -> &'static str {
    let has = |base: &Path, name: &str| base.join(format!("agents/{name}.md")).is_file();
    if has(claude_dir, "root")
        && !has(claude_dir, "orchestrator")
        && !has(&dir.join(".claude"), "orchestrator")
    {
        "root"
    } else {
        "orchestrator"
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
