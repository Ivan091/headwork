//! `console` and `desk`: the on-demand sessions the user opens (`docs/decisions/2026-12-09-console-session.md`,
//! `docs/decisions/2026-12-10-several-consoles.md`, `docs/decisions/2026-12-11-desk-session.md`).
//!
//! One launcher serves both over a [`Profile`] (folder, workspace, tab titles, defaults, first prompt, argv shape). The
//! rest of this header describes the console; the desk is the same session with no task and no worktree, in
//! `<home>/desk/`, with every built-in tool and the user's MCP servers, on Opus at high effort.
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
use headwork_adapters::runtime::{
    ClaudeLaunch, ENV_EXE, ENV_HOME, ENV_PLUGIN_DIR, ENV_ROLE, ENV_SESSION, force_hyperlink,
};
use headwork_core::process::Liveness;
use headwork_core::{
    Actor, Config, ConsoleConfig, DeskConfig, Effort, Model, PermissionMode, ProjectName, Role,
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
pub const CONSOLE_BUILTIN_TOOLS: &str = "AskUserQuestion,SendUserFile";

/// The tools a console may call without a prompt (`--allowedTools`): every tool of its MCP server.
pub const CONSOLE_ALLOWED_TOOLS: &str = "mcp__headwork__*";

/// The environment that loads every MCP tool up front, since `--tools` removes `ToolSearch`.
pub const ENV_TOOL_SEARCH: &str = "ENABLE_TOOL_SEARCH";

/// The first prompt of a new console.
pub const CONSOLE_PROMPT: &str = "You are the headwork console. Read the state with your tools (board, inbox, status) \
     when the user asks, and wait for the user's words.";

/// The host workspace the desks open in.
pub const DESK_WORKSPACE: &str = "headwork desk";

/// The first desk's session name, also its Remote Control name and tab title.
pub const DESK_NAME: &str = "desk";

/// The desks' folder under the headwork home.
pub const DESK_DIR: &str = "desk";

/// The desk's model when neither the flag nor `[desk] model` names one.
pub const DESK_MODEL: Model = Model::Opus;

/// The desk's effort when none is named.
pub const DESK_EFFORT: Effort = Effort::High;

/// The first prompt of a new desk.
pub const DESK_PROMPT: &str = "You are the headwork desk: a general session for work across the projects and the machine. \
     Wait for the user's words.";

/// What differs between the sessions this launcher starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// The role the session is recorded with.
    pub role: Role,
    /// The first session's name and tab title; later ones add `-2`, `-3`, ...
    pub name: &'static str,
    /// The `headwork` subcommand that opens it.
    pub command: &'static str,
    /// The host workspace it opens in.
    pub workspace: &'static str,
    /// Its folder under the headwork home.
    pub dir: &'static str,
    /// The first prompt of a new session.
    pub prompt: &'static str,
    /// The prompt of a continued session.
    pub resume_prompt: &'static str,
}

impl Profile {
    /// The console's profile.
    pub const CONSOLE: Self = Self {
        role: Role::Console,
        name: CONSOLE_NAME,
        command: "console",
        workspace: CONSOLE_WORKSPACE,
        dir: CONSOLE_DIR,
        prompt: CONSOLE_PROMPT,
        resume_prompt: "The user opened the console again; wait for their words.",
    };

    /// The desk's profile.
    pub const DESK: Self = Self {
        role: Role::Desk,
        name: DESK_NAME,
        command: "desk",
        workspace: DESK_WORKSPACE,
        dir: DESK_DIR,
        prompt: DESK_PROMPT,
        resume_prompt: "The user opened the desk again; wait for their words.",
    };

    /// The profile of a task-less role; the worker has none and reads as the console's.
    #[must_use]
    pub const fn of(role: Role) -> Self {
        match role {
            Role::Desk => Self::DESK,
            Role::Console | Role::Worker => Self::CONSOLE,
        }
    }
}

/// How a console or a desk starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleStart {
    /// The session kind: [`Role::Console`] or [`Role::Desk`].
    pub role: Role,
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
    /// Continue this ended session's conversation instead of the newest one (a restart); implies `resume`.
    pub continue_session: Option<String>,
    /// The tab title to keep, when no live session holds it.
    pub title: Option<String>,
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

    /// A desk start with the model and effort `[desk]` names.
    #[must_use]
    pub fn desk_from_config(config: &DeskConfig) -> Self {
        Self {
            role: Role::Desk,
            model: config.model,
            effort: config.effort,
            ..Self::default()
        }
    }

    /// A start of `role` with the model and effort its config section names.
    #[must_use]
    pub fn for_role(config: &Config, role: Role) -> Self {
        match role {
            Role::Desk => Self::desk_from_config(&config.desk),
            Role::Console | Role::Worker => Self::from_config(&config.console),
        }
    }

    /// The two starts of `headwork start`: the desk, then the console, each new and with the model and effort its section names.
    #[must_use]
    pub fn pair(desk: &DeskConfig, console: &ConsoleConfig) -> [Self; 2] {
        [
            Self {
                new: true,
                ..Self::desk_from_config(desk)
            },
            Self {
                new: true,
                ..Self::from_config(console)
            },
        ]
    }

    /// The profile of the session this start opens.
    #[must_use]
    pub const fn profile(&self) -> Profile {
        Profile::of(self.role)
    }
}

impl Default for ConsoleStart {
    fn default() -> Self {
        Self {
            role: Role::Console,
            model: CONSOLE_MODEL,
            effort: CONSOLE_EFFORT,
            resume: false,
            new: false,
            project: None,
            continue_session: None,
            title: None,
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
    profile_dir(home, &Profile::CONSOLE)
}

/// The folder a profile's workspace opens in, created when missing.
///
/// # Errors
///
/// Fails when the folder cannot be made.
pub fn profile_dir(home: &Home, profile: &Profile) -> Result<PathBuf> {
    let dir = home.root().join(profile.dir);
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
    run_dir_of(home, &Profile::CONSOLE, project)
}

/// The folder a session of `profile` with this `project` runs in: the project's main checkout, or the profile's folder.
///
/// # Errors
///
/// Fails when the project is unknown (the message names the known ones), its main checkout is not a folder, or the
/// profile's folder cannot be made.
pub fn run_dir_of(home: &Home, profile: &Profile, project: Option<&str>) -> Result<PathBuf> {
    let Some(name) = project else {
        return profile_dir(home, profile);
    };
    let config = home.load_config()?;
    config.require_projects()?;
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
            headwork_adapters::worktree::same_path(&home.expand(&project.main_path), Path::new(dir))
        })
        .map(|project| project.name.to_string())
}

/// The lowest free tab title among the live consoles: `console`, then `console-2`, `console-3`, ...
#[must_use]
pub fn next_title(live: &[SessionRow]) -> String {
    next_title_of(&Profile::CONSOLE, live)
}

/// The lowest free tab title among the live sessions of `profile`: `desk`, then `desk-2`, `desk-3`, ...
#[must_use]
pub fn next_title_of(profile: &Profile, live: &[SessionRow]) -> String {
    let name = profile.name;
    let taken = |title: &str| live.iter().any(|row| row.rc_name == title);
    if !taken(name) {
        return name.to_owned();
    }
    (2..=live.len() + 2)
        .map(|number| format!("{name}-{number}"))
        .find(|title| !taken(title))
        .unwrap_or_else(|| name.to_owned())
}

/// The live console sessions, newest first: every console row not ended whose launcher still runs.
///
/// A row whose launcher is gone is marked ended, so a console closed with its pane never blocks the next.
///
/// # Errors
///
/// Returns a store failure.
pub fn live_consoles(store: &mut Store) -> Result<Vec<SessionRow>> {
    live_sessions(store, Role::Console)
}

/// The live sessions of a task-less `role`, newest first, with the rows of dead launchers marked ended.
///
/// # Errors
///
/// Returns a store failure.
pub fn live_sessions(store: &mut Store, role: Role) -> Result<Vec<SessionRow>> {
    let mut alive = Vec::new();
    for row in store.live_sessions_of(role)? {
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
    board.desk.retain(launcher_alive);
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
    let profile = start.profile();
    let live = live_sessions(store, profile.role)?;
    if let Some(row) = existing(home, store, &live, start)? {
        return focus(host, &row);
    }
    let dir = run_dir_of(home, &profile, start.project.as_deref())?;
    host.ping().context("the terminal host is not running")?;
    let title = free_title(&profile, &live, start.title.as_deref());
    let ensured = host.ensure_control_tab(profile.workspace, &title, &profile_dir(home, &profile)?);
    super::place::record_host_notes(store, host, Actor::User, None)?;
    super::place::forget_reset_places(store, host, Actor::User, None)?;
    super::place::record_host_events(store, host, Actor::User, None)?;
    let (workspace, fresh) =
        ensured.with_context(|| format!("opening the {}'s workspace", profile.name))?;
    let mut argv = vec![
        super::slashed(exe),
        profile.command.to_owned(),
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
    if let Some(session) = &start.continue_session {
        argv.push("--continue-session".to_owned());
        argv.push(session.clone());
    } else if start.resume {
        argv.push("--continue".to_owned());
    }
    let target = super::place::tab(host, &workspace, fresh).unwrap_or(Target::Tab);
    let pane = host
        .spawn(&workspace, &dir, &title, &argv, &target)
        .with_context(|| format!("starting the {}'s pane", profile.name))?;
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

/// Focuses the live console `session`.
///
/// # Errors
///
/// Fails when no such console runs or the host refuses the focus.
pub fn focus_session(
    store: &mut Store,
    host: &dyn TerminalHost,
    session: &str,
) -> Result<ConsoleOpened> {
    focus_session_of(store, host, Role::Console, session)
}

/// Focuses the live session `session` of a task-less `role`.
///
/// # Errors
///
/// Fails when no such session runs or the host refuses the focus.
pub fn focus_session_of(
    store: &mut Store,
    host: &dyn TerminalHost,
    role: Role,
    session: &str,
) -> Result<ConsoleOpened> {
    let live = live_sessions(store, role)?;
    let row = live
        .iter()
        .find(|row| row.id == session)
        .with_context(|| format!("no {} runs as session {session}", Profile::of(role).name))?;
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
    home.load_config()?;
    let mut store = home.open_store()?;
    let profile = start.profile();
    let live = live_sessions(&mut store, profile.role)?;
    if let Some(row) = existing(home, &store, &live, start)? {
        return Ok(ConsoleHere::Running(Box::new(row)));
    }
    let (id, title, dir) = if start.resume {
        let row = match &start.continue_session {
            Some(session) => store
                .session(session)?
                .map(|(row, _)| row)
                .filter(|row| !live.iter().any(|l| l.id == row.id))
                .with_context(|| format!("no ended {} has session id {session}", profile.name))?,
            None => store
                .last_ended_session_of(profile.role)?
                .with_context(|| {
                    format!(
                        "no earlier {} to continue: run `headwork {}` without --continue",
                        profile.name, profile.command
                    )
                })?,
        };
        let dir = resume_dir(home, &profile, &store, &row, start.project.as_deref())?;
        store.session_resumed(&row.id, Actor::User)?;
        let title = free_title(&profile, &live, name.or(Some(&row.rc_name)));
        (row.id, title, dir)
    } else {
        let dir = run_dir_of(home, &profile, start.project.as_deref())?;
        let id = uuid::Uuid::new_v4().to_string();
        let title = free_title(&profile, &live, name);
        store.record_session(
            &NewSession {
                id: id.clone(),
                task_id: None,
                role: profile.role,
                rc_name: title.clone(),
                host: "zellij".to_owned(),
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
    match start_claude(home, &mut store, &running, start) {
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

/// The `claude` command of a console or desk session `id` named `name` in `dir`, running `exe`, with the plugin written
/// to `<home>/plugin/` loaded.
///
/// # Errors
///
/// Fails when the plugin files cannot be written or the start's argv cannot be built.
pub fn session_command(
    home: &Home,
    exe: &Path,
    (id, name, dir): (&str, &str, &Path),
    start: &ConsoleStart,
) -> Result<Command> {
    let plugin = super::plugin_files::load(home, exe)?;
    let profile = start.profile();
    let argv = launch_argv(
        home,
        exe,
        start,
        &ClaudeLaunch {
            plugin_dir: plugin.flag(),
            settings: None,
            session_id: id,
            resume: start.resume,
            name,
            remote_control: true,
            model: Some(start.model),
            effort: Some(start.effort),
            permission_mode: PermissionMode::Auto,
            prompt: if start.resume {
                profile.resume_prompt
            } else {
                profile.prompt
            },
        },
    )?;
    let (program, rest) = argv.split_first().context("an empty argv")?;
    let mut command = Command::new(program);
    command
        .args(rest)
        .current_dir(dir)
        .env_remove(headwork_adapters::host::zellij::MSYS2_ARG_CONV_VAR)
        .env(ENV_SESSION, id)
        .env(ENV_ROLE, profile.role.as_str())
        .env(ENV_HOME, home.root())
        .env(ENV_EXE, exe)
        .env(ENV_PLUGIN_DIR, &plugin.dir)
        .env(
            ENV_TOOL_SEARCH,
            if profile.role == Role::Desk {
                "true"
            } else {
                "false"
            },
        );
    force_hyperlink(&mut command);
    Ok(command)
}

fn start_claude(
    home: &Home,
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
    let surface = headwork_core::config::own_surface(|name| std::env::var(name).ok());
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
    let mut command = session_command(home, &exe, (id, name, dir), start)?;
    proc::ignore_interrupts()?;
    let child = OwnedChild::spawn(&mut command)?;
    let tree = match child.ownership() {
        Ownership::Job => "job".to_owned(),
        Ownership::ProcessGroup => "process-group".to_owned(),
        Ownership::Unowned(reason) => format!("unowned: {reason}"),
    };
    super::launch::record_launch(store, id, &child, &tree)?;
    super::launch::record_build(store, None, id, &exe)?;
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

/// Writes the console's launch files under `<home>/console/`.
///
/// `.claude/settings.json` is the pin for a resume in that folder; `settings.json` (the pin merged with the plugin's
/// settings layer, passed with `--settings`) and `mcp.json` sit beside it.
///
/// # Errors
///
/// Fails when a folder or file cannot be written.
pub fn write_launch_files(home: &Home, exe: &Path, model: Model) -> Result<LaunchFiles> {
    let dir = console_dir(home)?;
    let pinned = pinned_settings(model);
    let layered =
        super::plugin_files::merge_settings(&super::plugin_files::settings_text(exe), &pinned)?;
    let claude_dir = dir.join(".claude");
    std::fs::create_dir_all(&claude_dir)
        .with_context(|| format!("making {}", claude_dir.display()))?;
    let write = write_atomic;
    write(&claude_dir.join("settings.json"), &pinned)?;
    let files = LaunchFiles {
        mcp_config: dir.join("mcp.json"),
        settings: dir.join("settings.json"),
    };
    write(&files.settings, &layered)?;
    write(&files.mcp_config, &console_mcp_config(exe))?;
    Ok(files)
}

/// Writes `text` to a temporary file beside `path` and renames it over `path`, so a reader or a concurrent launch never
/// sees a half-written file.
///
/// # Errors
///
/// Fails when the temporary file cannot be written or renamed.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let temp = path.with_file_name(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    std::fs::write(&temp, text).with_context(|| format!("writing {}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|error| {
        std::fs::remove_file(&temp).ok();
        anyhow::Error::new(error).context(format!("replacing {}", path.display()))
    })
}

/// The flags that make a console forward only: the one built-in tool, headwork's MCP server alone with its tools allowed,
/// and `--settings` with the pin merged with the plugin's settings layer.
#[must_use]
pub fn forward_flags(files: &LaunchFiles) -> Vec<String> {
    let mut flags = vec![
        "--tools".to_owned(),
        CONSOLE_BUILTIN_TOOLS.to_owned(),
        "--strict-mcp-config".to_owned(),
        "--mcp-config".to_owned(),
        super::slashed(&files.mcp_config),
        "--allowedTools".to_owned(),
        CONSOLE_ALLOWED_TOOLS.to_owned(),
    ];
    flags.push("--settings".to_owned());
    flags.push(super::slashed(&files.settings));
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
    if start.role == Role::Desk {
        let settings = write_desk_files(home, exe, start.model, start.effort)?;
        return Ok(launch.argv_with(&desk_flags(&settings)));
    }
    let files = write_launch_files(home, exe, start.model)?;
    Ok(launch.argv_with(&forward_flags(&files)))
}

/// The settings text that pins a desk's model, effort and auto mode, as [`pinned_settings`] does for a console.
#[must_use]
pub fn pinned_desk_settings(model: Model, effort: Effort) -> String {
    serde_json::json!({
        "model": model.as_str(),
        "effortLevel": effort.as_str(),
        "permissions": { "defaultMode": PermissionMode::Auto.as_str() },
    })
    .to_string()
}

/// Writes the desk's pin and returns the path of `<home>/desk/settings.json`.
///
/// `<home>/desk/.claude/settings.json` is read by a resume in that folder; `settings.json` beside it, the pin merged
/// with the plugin's settings layer, is passed with `--settings`, so no file lands in the checkout.
///
/// # Errors
///
/// Fails when a folder or file cannot be written.
pub fn write_desk_files(home: &Home, exe: &Path, model: Model, effort: Effort) -> Result<PathBuf> {
    let dir = profile_dir(home, &Profile::DESK)?;
    let pinned = pinned_desk_settings(model, effort);
    let claude_dir = dir.join(".claude");
    std::fs::create_dir_all(&claude_dir)
        .with_context(|| format!("making {}", claude_dir.display()))?;
    write_atomic(&claude_dir.join("settings.json"), &pinned)?;
    let settings = dir.join("settings.json");
    let layered =
        super::plugin_files::merge_settings(&super::plugin_files::settings_text(exe), &pinned)?;
    write_atomic(&settings, &layered)?;
    Ok(settings)
}

/// The flags of a desk's `claude`: none that restrict tools or MCP servers; `--settings` with the merged file.
#[must_use]
pub fn desk_flags(settings: &Path) -> Vec<String> {
    vec!["--settings".to_owned(), super::slashed(settings)]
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
    let dir = run_dir_of(home, &start.profile(), Some(project))?;
    for row in live {
        if store
            .session_dir(&row.id)?
            .is_some_and(|ran_in| headwork_adapters::worktree::same_path(Path::new(&ran_in), &dir))
        {
            return Ok(Some(row.clone()));
        }
    }
    Ok(None)
}

pub(super) fn free_title(profile: &Profile, live: &[SessionRow], wanted: Option<&str>) -> String {
    wanted
        .filter(|title| !live.iter().any(|row| row.rc_name == *title))
        .map_or_else(|| next_title_of(profile, live), ToOwned::to_owned)
}

fn resume_dir(
    home: &Home,
    profile: &Profile,
    store: &Store,
    row: &SessionRow,
    project: Option<&str>,
) -> Result<PathBuf> {
    let Some(recorded) = store.session_dir(&row.id)? else {
        return run_dir_of(home, profile, project);
    };
    let recorded = PathBuf::from(recorded);
    if let Some(project) = project {
        let wanted = run_dir_of(home, profile, Some(project))?;
        if !headwork_adapters::worktree::same_path(&recorded, &wanted) {
            bail!(
                "the {} to continue ran in {}; --continue cannot move it to the main checkout of `{project}`",
                profile.name,
                recorded.display()
            );
        }
    }
    Ok(recorded)
}
