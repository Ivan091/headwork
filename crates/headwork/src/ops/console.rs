//! `console`: the on-demand session the user opens to steer headwork (`docs/decisions/2026-12-09-console-session.md`,
//! `docs/decisions/2026-12-10-several-consoles.md`).
//!
//! A console is a `sessions` row with the role `console` and no task. It runs `claude --remote-control` in
//! `<home>/console/`, a folder with no repository, or in a project's main checkout with `--project`. Any number run at
//! once, each in its own tab titled `console`, `console-2`, ...: asked for again without `--new`, the newest live one is
//! focused (or named, with `--here`) instead of another start. Park and resume leave them out.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use headwork_adapters::host::{SurfaceId, Target, TerminalHost, WorkspaceId};
use headwork_adapters::proc::{self, OwnedChild, Ownership};
use headwork_adapters::runtime::{ClaudeLaunch, ENV_EXE, ENV_HOME, ENV_ROLE, ENV_SESSION};
use headwork_core::process::Liveness;
use headwork_core::{
    Actor, Config, ConsoleConfig, Effort, Model, PermissionMode, ProjectName, Role,
};
use headwork_store::{Board, Launched, NewSession, Place, ProjectRow, SessionRow, Store};
use serde::Serialize;

use crate::home::Home;

/// The host workspace the consoles open in.
pub const CONSOLE_WORKSPACE: &str = "headwork console";

/// The first console's session name, also its Remote Control name and tab title.
pub const CONSOLE_NAME: &str = "console";

/// The consoles' folder under the headwork home.
pub const CONSOLE_DIR: &str = "console";

/// The console's model when neither the flag nor `[console] model` names one: it only forwards the user's words.
pub const CONSOLE_MODEL: Model = Model::Haiku;

/// The console's effort when none is named.
pub const CONSOLE_EFFORT: Effort = Effort::Medium;

/// The console's MCP server in its own `--mcp-config`; its tools are `mcp__headwork__<tool>`.
pub const CONSOLE_SERVER: &str = "headwork";

/// The built-in tools a console keeps (`--tools`): only the question dialog.
pub const CONSOLE_BUILTIN_TOOLS: &str = "AskUserQuestion";

/// The tools a console may call without a prompt (`--allowedTools`): every tool of its MCP server.
pub const CONSOLE_ALLOWED_TOOLS: &str = "mcp__headwork__*";

/// The environment that loads every MCP tool up front, since `--tools` removes `ToolSearch`.
pub const ENV_TOOL_SEARCH: &str = "ENABLE_TOOL_SEARCH";

/// The first prompt of a new console.
pub const CONSOLE_PROMPT: &str = "You are the headwork console. Read the state with your tools (board, inbox, status) \
     when the user asks, and wait for the user's words.";

/// How a console starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleStart {
    /// The model.
    pub model: Model,
    /// The effort.
    pub effort: Effort,
    /// Continue the newest ended console conversation instead of a new one.
    pub resume: bool,
    /// Start another console even while one runs.
    pub new: bool,
    /// The project whose main checkout the console runs in; none runs it in `<home>/console/`.
    pub project: Option<String>,
}

impl ConsoleStart {
    /// A start with the model and effort `[console]` names.
    #[must_use]
    pub fn from_config(config: &ConsoleConfig) -> Self {
        Self {
            model: config.model,
            effort: config.effort,
            ..Self::default()
        }
    }
}

impl Default for ConsoleStart {
    fn default() -> Self {
        Self {
            model: CONSOLE_MODEL,
            effort: CONSOLE_EFFORT,
            resume: false,
            new: false,
            project: None,
        }
    }
}

/// What asking for the console did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ConsoleOpened {
    /// A console runs already; the newest one's pane was brought to the front.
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
        /// Its tab title: `console`, `console-2`, ...
        title: String,
    },
}

/// The folder the consoles' workspace opens in, created when missing.
///
/// # Errors
///
/// Fails when the folder cannot be made.
pub fn console_dir(home: &Home) -> Result<PathBuf> {
    let dir = home.root().join(CONSOLE_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    Ok(dir)
}

/// The folder a console with this `project` runs in: the project's main checkout, or [`console_dir`] with none.
///
/// # Errors
///
/// Fails when the project is unknown (the message names the known ones), its main checkout is not a folder, or the
/// console's folder cannot be made.
pub fn run_dir(home: &Home, project: Option<&str>) -> Result<PathBuf> {
    let Some(name) = project else {
        return console_dir(home);
    };
    let config = home.load_config()?;
    let known = || {
        config
            .projects
            .keys()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let parsed = name
        .parse::<ProjectName>()
        .ok()
        .and_then(|parsed| config.project(&parsed))
        .with_context(|| format!("unknown project `{name}`; known projects: {}", known()))?;
    let main = home.expand(&parsed.main);
    if !main.is_dir() {
        bail!(
            "the main checkout of `{name}` is not a folder: {}",
            main.display()
        );
    }
    Ok(main)
}

/// The project whose main checkout is `dir`, if any.
#[must_use]
pub fn project_of(home: &Home, projects: &[ProjectRow], dir: &str) -> Option<String> {
    projects
        .iter()
        .find(|project| {
            super::dash_machine::same_path(&home.expand(&project.main_path), Path::new(dir))
        })
        .map(|project| project.name.to_string())
}

/// The lowest free tab title among the live consoles: `console`, then `console-2`, `console-3`, ...
#[must_use]
pub fn next_title(live: &[SessionRow]) -> String {
    let taken = |title: &str| live.iter().any(|row| row.rc_name == title);
    if !taken(CONSOLE_NAME) {
        return CONSOLE_NAME.to_owned();
    }
    (2..=live.len() + 2)
        .map(|number| format!("{CONSOLE_NAME}-{number}"))
        .find(|title| !taken(title))
        .unwrap_or_else(|| CONSOLE_NAME.to_owned())
}

/// The live console sessions, newest first: every console row not ended whose launcher still runs.
///
/// A row whose launcher is gone is marked ended, so a console closed with its pane never blocks the next.
///
/// # Errors
///
/// Returns a store failure.
pub fn live_consoles(store: &mut Store) -> Result<Vec<SessionRow>> {
    let mut alive = Vec::new();
    for row in store.live_console_sessions()? {
        if launcher_alive(&row) {
            alive.push(row);
        } else {
            store.session_ended(&row.id, None)?;
        }
    }
    Ok(alive)
}

/// Whether a console row's launcher still runs: a row with no recorded launcher belongs to a `--here` process that
/// never got to record one, so it is dead.
#[must_use]
pub fn launcher_alive(row: &SessionRow) -> bool {
    row.launcher()
        .is_some_and(|launcher| proc::recorded_liveness(&launcher) == Liveness::Alive)
}

/// Drops each of the board's consoles whose launcher is gone: the one liveness rule every reader of the board applies.
pub fn live_only(board: &mut Board) {
    board.console.retain(launcher_alive);
}

/// Opens a console in the host, or brings the newest live one to the front.
///
/// The pane runs `headwork console --here --new` with the same flags in the workspace [`CONSOLE_WORKSPACE`]; that
/// process records the session and runs `claude`.
///
/// # Errors
///
/// Fails when the store cannot be read, the project is unknown, or the host is down or refuses the pane or the focus.
pub fn open(
    home: &Home,
    store: &mut Store,
    host: &dyn TerminalHost,
    exe: &Path,
    start: &ConsoleStart,
) -> Result<ConsoleOpened> {
    let live = live_consoles(store)?;
    if let Some(row) = existing(home, store, &live, start)? {
        return focus(host, &row);
    }
    let dir = run_dir(home, start.project.as_deref())?;
    host.ping().context("the terminal host is not running")?;
    let (workspace, fresh) = host
        .ensure_workspace(CONSOLE_WORKSPACE, &console_dir(home)?)
        .context("opening the console's workspace")?;
    let title = next_title(&live);
    let mut argv = vec![
        super::slashed(exe),
        "console".to_owned(),
        "--here".to_owned(),
        "--new".to_owned(),
        "--model".to_owned(),
        start.model.as_str().to_owned(),
        "--effort".to_owned(),
        start.effort.as_str().to_owned(),
        "--home".to_owned(),
        super::slashed(home.root()),
        "--workspace".to_owned(),
        workspace.as_str().to_owned(),
        "--name".to_owned(),
        title.clone(),
    ];
    if let Some(project) = &start.project {
        argv.push("--project".to_owned());
        argv.push(project.clone());
    }
    if start.resume {
        argv.push("--continue".to_owned());
    }
    let target = super::place::tab(host, &workspace, fresh).unwrap_or(Target::Tab);
    let pane = host
        .spawn(&workspace, &dir, &title, &argv, &target)
        .context("starting the console's pane")?;
    host.focus(Some(&workspace), &pane.surface).ok();
    Ok(ConsoleOpened::Opened {
        workspace: workspace.as_str().to_owned(),
        surface: pane.surface.as_str().to_owned(),
        title,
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

/// Focuses the live console `session`, as the dashboard's Focus button asks.
///
/// # Errors
///
/// Fails when no such console runs or the host refuses the focus.
pub fn focus_session(
    store: &mut Store,
    host: &dyn TerminalHost,
    session: &str,
) -> Result<ConsoleOpened> {
    let live = live_consoles(store)?;
    let row = live
        .iter()
        .find(|row| row.id == session)
        .with_context(|| format!("no console runs as session {session}"))?;
    focus(host, row)
}

/// What `headwork console --here` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleHere {
    /// A console runs already and `--new` was not given; this one did not start.
    Running(Box<SessionRow>),
    /// The console ran here and `claude` exited with this code.
    Exited(Option<i32>),
}

/// Runs a console in the current terminal until `claude` exits, recorded as a `console` session with no task.
///
/// `workspace` is the host workspace the pane was opened in, when `headwork console` opened one; the surface comes
/// from the host's variable in the environment. `name` is the tab title the opener chose; without one the lowest free
/// title is used.
///
/// # Errors
///
/// Fails when the store or config cannot be read, the project is unknown, there is no earlier console to continue, or
/// `claude` does not start.
pub fn run_here(
    home: &Home,
    start: &ConsoleStart,
    workspace: Option<&str>,
    name: Option<&str>,
) -> Result<ConsoleHere> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    let live = live_consoles(&mut store)?;
    if let Some(row) = existing(home, &store, &live, start)? {
        return Ok(ConsoleHere::Running(Box::new(row)));
    }
    let (id, title, dir) = if start.resume {
        let row = store
            .last_ended_console_session()?
            .context("no earlier console to continue: run `headwork console` without --continue")?;
        let dir = resume_dir(home, &store, &row, start.project.as_deref())?;
        store.session_resumed(&row.id, Actor::User)?;
        let title = free_title(&live, name.or(Some(&row.rc_name)));
        (row.id, title, dir)
    } else {
        let dir = run_dir(home, start.project.as_deref())?;
        let id = uuid::Uuid::new_v4().to_string();
        let title = free_title(&live, name);
        store.record_session(
            &NewSession {
                id: id.clone(),
                task_id: None,
                role: Role::Console,
                rc_name: title.clone(),
                host: config.machine.host.as_str().to_owned(),
                host_workspace: None,
                host_surface: None,
            },
            Actor::User,
        )?;
        (id, title, dir)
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
    let running = Running {
        id: &id,
        name: &title,
        dir: &dir,
        workspace,
    };
    match start_claude(home, &config, &mut store, &running, start) {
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

struct Running<'a> {
    id: &'a str,
    name: &'a str,
    dir: &'a Path,
    workspace: Option<&'a str>,
}

fn start_claude(
    home: &Home,
    config: &Config,
    store: &mut Store,
    running: &Running<'_>,
    start: &ConsoleStart,
) -> Result<OwnedChild> {
    let Running {
        id,
        name,
        dir,
        workspace,
    } = *running;
    store.set_session_dir(id, &super::slashed(dir))?;
    store.set_session_mode(id, PermissionMode::Auto, Actor::User)?;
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
    let argv = launch_argv(
        home,
        &exe,
        start,
        &ClaudeLaunch {
            plugin_dir: plugin_dir.as_deref(),
            session_id: id,
            resume: start.resume,
            name,
            remote_control: true,
            model: Some(start.model),
            effort: Some(start.effort),
            permission_mode: PermissionMode::Auto,
            prompt: if start.resume {
                "The user opened the console again; wait for their words."
            } else {
                CONSOLE_PROMPT
            },
        },
    )?;
    let (program, rest) = argv.split_first().context("an empty argv")?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .current_dir(dir)
        .env(ENV_SESSION, id)
        .env(ENV_ROLE, Role::Console.as_str())
        .env(ENV_HOME, home.root())
        .env(ENV_EXE, &exe)
        .env(ENV_TOOL_SEARCH, "false");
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

/// The files a console launch reads, written under `<home>/console/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFiles {
    /// The MCP config naming only `headwork mcp`.
    pub mcp_config: PathBuf,
    /// The settings that pin the model and the auto mode, passed with `--settings` for a `--project` console.
    pub settings: PathBuf,
}

/// The settings text that pins a console's model and auto mode: a project's settings beat the user's own, so a resume
/// from the Claude app or Remote Control keeps both.
#[must_use]
pub fn pinned_settings(model: Model) -> String {
    serde_json::json!({
        "model": model.as_str(),
        "permissions": { "defaultMode": PermissionMode::Auto.as_str() },
    })
    .to_string()
}

/// The MCP config text of a console: only `headwork mcp`, run by `exe`.
#[must_use]
pub fn console_mcp_config(exe: &Path) -> String {
    serde_json::json!({
        "mcpServers": {
            CONSOLE_SERVER: { "command": super::slashed(exe), "args": ["mcp"] },
        },
    })
    .to_string()
}

/// Writes the console's launch files: `<home>/console/.claude/settings.json` (the pin for a resume in that folder),
/// `settings.json` and `mcp.json` beside it.
///
/// # Errors
///
/// Fails when a folder or file cannot be written.
pub fn write_launch_files(home: &Home, exe: &Path, model: Model) -> Result<LaunchFiles> {
    let dir = console_dir(home)?;
    let pinned = pinned_settings(model);
    let claude_dir = dir.join(".claude");
    std::fs::create_dir_all(&claude_dir)
        .with_context(|| format!("making {}", claude_dir.display()))?;
    let write = |path: &Path, text: &str| {
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
    };
    write(&claude_dir.join("settings.json"), &pinned)?;
    let files = LaunchFiles {
        mcp_config: dir.join("mcp.json"),
        settings: dir.join("settings.json"),
    };
    write(&files.settings, &pinned)?;
    write(&files.mcp_config, &console_mcp_config(exe))?;
    Ok(files)
}

/// The flags that make a console forward only: the one built-in tool, headwork's MCP server alone with its tools allowed,
/// and `--settings` for a console that runs in a project's checkout.
#[must_use]
pub fn forward_flags(files: &LaunchFiles, with_settings: bool) -> Vec<String> {
    let mut flags = vec![
        "--tools".to_owned(),
        CONSOLE_BUILTIN_TOOLS.to_owned(),
        "--strict-mcp-config".to_owned(),
        "--mcp-config".to_owned(),
        super::slashed(&files.mcp_config),
        "--allowedTools".to_owned(),
        CONSOLE_ALLOWED_TOOLS.to_owned(),
    ];
    if with_settings {
        flags.push("--settings".to_owned());
        flags.push(super::slashed(&files.settings));
    }
    flags
}

/// The argv of a console's `claude`: the launch plus the forward-only flags, after writing the launch files.
///
/// # Errors
///
/// Fails when the launch files cannot be written.
pub fn launch_argv(
    home: &Home,
    exe: &Path,
    start: &ConsoleStart,
    launch: &ClaudeLaunch<'_>,
) -> Result<Vec<String>> {
    let files = write_launch_files(home, exe, start.model)?;
    Ok(launch.argv_with(&forward_flags(&files, start.project.is_some())))
}

fn existing(
    home: &Home,
    store: &Store,
    live: &[SessionRow],
    start: &ConsoleStart,
) -> Result<Option<SessionRow>> {
    if start.new {
        return Ok(None);
    }
    let Some(project) = start.project.as_deref() else {
        return Ok(live.first().cloned());
    };
    let dir = run_dir(home, Some(project))?;
    for row in live {
        if store
            .session_dir(&row.id)?
            .is_some_and(|ran_in| super::dash_machine::same_path(Path::new(&ran_in), &dir))
        {
            return Ok(Some(row.clone()));
        }
    }
    Ok(None)
}

fn free_title(live: &[SessionRow], wanted: Option<&str>) -> String {
    wanted
        .filter(|title| !live.iter().any(|row| row.rc_name == *title))
        .map_or_else(|| next_title(live), ToOwned::to_owned)
}

fn resume_dir(
    home: &Home,
    store: &Store,
    row: &SessionRow,
    project: Option<&str>,
) -> Result<PathBuf> {
    let Some(recorded) = store.session_dir(&row.id)? else {
        return run_dir(home, project);
    };
    let recorded = PathBuf::from(recorded);
    if let Some(project) = project {
        let wanted = run_dir(home, Some(project))?;
        if !super::dash_machine::same_path(&recorded, &wanted) {
            bail!(
                "the console to continue ran in {}; --continue cannot move it to the main checkout of `{project}`",
                recorded.display()
            );
        }
    }
    Ok(recorded)
}
