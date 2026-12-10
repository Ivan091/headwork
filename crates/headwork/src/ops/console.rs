//! `console`: the on-demand session the user opens to steer headwork (`docs/decisions/2026-12-09-console-session.md`).
//!
//! The console is a `sessions` row with the role `console` and no task. It runs `claude --remote-control` in
//! `<home>/console/`, a folder with no repository, so it holds no task folder and no project hook applies. One console
//! runs at a time: asked for again, a live one is focused in the host (or named, with `--here`) instead of a second
//! start. Park and resume leave it out.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use headwork_adapters::host::{SurfaceId, Target, TerminalHost, WorkspaceId};
use headwork_adapters::proc::{self, OwnedChild, Ownership};
use headwork_adapters::runtime::{ClaudeLaunch, ENV_EXE, ENV_HOME, ENV_ROLE, ENV_SESSION};
use headwork_core::process::Liveness;
use headwork_core::{Actor, Config, Effort, Model, PermissionMode, Role};
use headwork_store::{Board, Launched, NewSession, Place, SessionRow, Store};
use serde::Serialize;

use crate::home::Home;

/// The host workspace the console opens in, and its pane's label and Remote Control name.
pub const CONSOLE_WORKSPACE: &str = "headwork console";

/// The console's session name, also its Remote Control name.
pub const CONSOLE_NAME: &str = "console";

/// The console's folder under the headwork home.
pub const CONSOLE_DIR: &str = "console";

/// The console's model when none is named: steering is routine work.
pub const CONSOLE_MODEL: Model = Model::Sonnet;

/// The console's effort when none is named.
pub const CONSOLE_EFFORT: Effort = Effort::Medium;

/// The first prompt of a new console.
pub const CONSOLE_PROMPT: &str = "You are the headwork console. Read the state with your tools (board, inbox, status) \
     when the user asks, and wait for the user's words.";

/// How a console starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsoleStart {
    /// The model.
    pub model: Model,
    /// The effort.
    pub effort: Effort,
    /// Continue the last console conversation instead of a new one.
    pub resume: bool,
}

impl Default for ConsoleStart {
    fn default() -> Self {
        Self {
            model: CONSOLE_MODEL,
            effort: CONSOLE_EFFORT,
            resume: false,
        }
    }
}

/// What asking for the console did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConsoleOpened {
    /// A console runs already; its pane was brought to the front.
    Focused {
        /// Its session id.
        session: String,
    },
    /// A console runs already in a terminal headwork cannot focus (started with `--here` outside the host).
    Running {
        /// Its session id.
        session: String,
    },
    /// A new console was started in the host.
    Opened {
        /// The workspace.
        workspace: String,
        /// The surface it runs in.
        surface: String,
    },
}

/// The console's folder, created when missing.
///
/// # Errors
///
/// Fails when the folder cannot be made.
pub fn console_dir(home: &Home) -> Result<PathBuf> {
    let dir = home.root().join(CONSOLE_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    Ok(dir)
}

/// The live console session: the newest console row not ended whose launcher still runs.
///
/// A row whose launcher is gone is marked ended, so a console closed with its pane never blocks the next.
///
/// # Errors
///
/// Returns a store failure.
pub fn live_console(store: &mut Store) -> Result<Option<SessionRow>> {
    let Some(row) = store.live_console_session()? else {
        return Ok(None);
    };
    if launcher_alive(&row) {
        return Ok(Some(row));
    }
    store.session_ended(&row.id, None)?;
    Ok(None)
}

/// Whether a console row's launcher still runs: a row with no recorded launcher belongs to a `--here` process that
/// never got to record one, so it is dead.
#[must_use]
pub fn launcher_alive(row: &SessionRow) -> bool {
    row.launcher()
        .is_some_and(|launcher| proc::recorded_liveness(&launcher) == Liveness::Alive)
}

/// Drops the board's console when its launcher is gone: the one liveness rule every reader of the board applies.
pub fn live_only(board: &mut Board) {
    if board
        .console
        .as_ref()
        .is_some_and(|row| !launcher_alive(row))
    {
        board.console = None;
    }
}

/// Opens the console in the host, or brings the live one to the front.
///
/// The pane runs `headwork console --here` with the same flags in the workspace [`CONSOLE_WORKSPACE`]; that process
/// records the session and runs `claude`.
///
/// # Errors
///
/// Fails when the store cannot be read, or the host is down or refuses the pane or the focus.
pub fn open(
    home: &Home,
    store: &mut Store,
    host: &dyn TerminalHost,
    exe: &Path,
    start: ConsoleStart,
) -> Result<ConsoleOpened> {
    if let Some(row) = live_console(store)? {
        return focus(host, &row);
    }
    host.ping().context("the terminal host is not running")?;
    let dir = console_dir(home)?;
    let (workspace, fresh) = host
        .ensure_workspace(CONSOLE_WORKSPACE, &dir)
        .context("opening the console's workspace")?;
    let mut argv = vec![
        super::slashed(exe),
        "console".to_owned(),
        "--here".to_owned(),
        "--model".to_owned(),
        start.model.as_str().to_owned(),
        "--effort".to_owned(),
        start.effort.as_str().to_owned(),
        "--home".to_owned(),
        super::slashed(home.root()),
        "--workspace".to_owned(),
        workspace.as_str().to_owned(),
    ];
    if start.resume {
        argv.push("--continue".to_owned());
    }
    let target = super::place::tab(host, &workspace, fresh).unwrap_or(Target::Tab);
    let pane = host
        .spawn(&workspace, &dir, CONSOLE_WORKSPACE, &argv, &target)
        .context("starting the console's pane")?;
    host.focus(Some(&workspace), &pane.surface).ok();
    Ok(ConsoleOpened::Opened {
        workspace: workspace.as_str().to_owned(),
        surface: pane.surface.as_str().to_owned(),
    })
}

fn focus(host: &dyn TerminalHost, row: &SessionRow) -> Result<ConsoleOpened> {
    let Some(surface) = row.host_surface.as_deref() else {
        return Ok(ConsoleOpened::Running {
            session: row.id.clone(),
        });
    };
    let workspace = row.host_workspace.clone().map(WorkspaceId);
    host.focus(workspace.as_ref(), &SurfaceId(surface.to_owned()))
        .context("focusing the console's pane")?;
    Ok(ConsoleOpened::Focused {
        session: row.id.clone(),
    })
}

/// What `headwork console --here` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleHere {
    /// A console runs already; this one did not start.
    Running(Box<SessionRow>),
    /// The console ran here and `claude` exited with this code.
    Exited(Option<i32>),
}

/// Runs the console in the current terminal until `claude` exits, recorded as a `console` session with no task.
///
/// `workspace` is the host workspace the pane was opened in, when `headwork console` opened one; the surface comes
/// from the host's variable in the environment.
///
/// # Errors
///
/// Fails when the store or config cannot be read, there is no earlier console to continue, or `claude` does not start.
pub fn run_here(home: &Home, start: ConsoleStart, workspace: Option<&str>) -> Result<ConsoleHere> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    if let Some(row) = live_console(&mut store)? {
        return Ok(ConsoleHere::Running(Box::new(row)));
    }
    let dir = console_dir(home)?;
    let id = if start.resume {
        let row = store
            .last_console_session()?
            .context("no earlier console to continue: run `headwork console` without --continue")?;
        store.session_resumed(&row.id, Actor::User)?;
        row.id
    } else {
        let id = uuid::Uuid::new_v4().to_string();
        store.record_session(
            &NewSession {
                id: id.clone(),
                task_id: None,
                role: Role::Console,
                rc_name: CONSOLE_NAME.to_owned(),
                host: config.machine.host.as_str().to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )?;
        id
    };
    let launcher = std::process::id();
    let launcher_identity = proc::identify(launcher);
    store.session_launcher_recorded(
        &id,
        Launched {
            pid: launcher,
            identity: launcher_identity.as_ref(),
        },
    )?;
    match start_claude(home, &config, &mut store, &id, &dir, start, workspace) {
        Ok(child) => {
            drop(store);
            let status = child.wait();
            let code = status
                .as_ref()
                .ok()
                .and_then(std::process::ExitStatus::code);
            home.open_store()?.session_ended(&id, code)?;
            status?;
            Ok(ConsoleHere::Exited(code))
        }
        Err(error) => {
            store.session_ended(&id, None).ok();
            Err(error)
        }
    }
}

fn start_claude(
    home: &Home,
    config: &Config,
    store: &mut Store,
    id: &str,
    dir: &Path,
    start: ConsoleStart,
    workspace: Option<&str>,
) -> Result<OwnedChild> {
    store.set_session_dir(id, &super::slashed(dir))?;
    store.set_session_mode(id, PermissionMode::Default, Actor::User)?;
    let surface = config
        .machine
        .host
        .surface_from_env(|name| std::env::var(name).ok());
    match (workspace, surface.as_deref()) {
        (Some(workspace), Some(surface)) => store.set_session_place(
            id,
            &Place {
                workspace,
                surface,
                pane: None,
                kind: None,
            },
            Actor::User,
        )?,
        (None, Some(surface)) => store.set_session_surface(id, surface, Actor::User)?,
        (_, None) => {}
    }
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let plugin_dir = super::launch::plugin_dir(home, config);
    let argv = ClaudeLaunch {
        plugin_dir: plugin_dir.as_deref(),
        session_id: id,
        resume: start.resume,
        name: CONSOLE_NAME,
        remote_control: true,
        model: Some(start.model),
        effort: Some(start.effort),
        permission_mode: PermissionMode::Default,
        prompt: if start.resume {
            "The user opened the console again; wait for their words."
        } else {
            CONSOLE_PROMPT
        },
    }
    .argv();
    let (program, rest) = argv.split_first().context("an empty argv")?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .current_dir(dir)
        .env(ENV_SESSION, id)
        .env(ENV_ROLE, Role::Console.as_str())
        .env(ENV_HOME, home.root())
        .env(ENV_EXE, &exe);
    proc::ignore_interrupts()?;
    let child = OwnedChild::spawn(&mut command)?;
    let tree = match child.ownership() {
        Ownership::Job => "job".to_owned(),
        Ownership::ProcessGroup => "process-group".to_owned(),
        Ownership::Unowned(reason) => format!("unowned: {reason}"),
    };
    super::launch::record_launch(store, id, &child, &tree)?;
    Ok(child)
}
