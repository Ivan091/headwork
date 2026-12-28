//! Restarting and closing the control sessions: the desks and the consoles, one at a time or all of `headwork-control`.
//!
//! A restart ends the session's Claude with `/exit` (killing the launcher when it does not end in time), then opens it
//! again in a pane under the same title, continuing its conversation (`--continue-session`) or, with `fresh`, starting a
//! new one. A close stops after the end. `restart_control` ends every desk and console, ends the host's control
//! sessions (so a broken Zellij session or its server is made again, and desks and consoles still in the older
//! `headwork-desk` and `headwork-console` sessions move into `headwork-control`), and opens each one again. With
//! `zellij_sessions = "one"` the shared session `headwork-all` holds the workers too and is not restarted: each desk and
//! console closes its own pane and opens again in its tab or a new one.
//!
//! The session that asks may be one of those it ends, so the commands run detached ([`start_detached`]) as park and
//! restart do. Task sessions are never touched.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use headwork_adapters::host::{Key, SurfaceId, TerminalHost, WorkspaceId};
use headwork_adapters::proc;
use headwork_adapters::runtime::ENV_SESSION;
use headwork_core::exit::ExitMode;
use headwork_core::process::Liveness;
use headwork_core::{Actor, Role};
use headwork_store::{SessionRow, Store};
use serde::Serialize;

use super::Env;
use super::console::{
    CONSOLE_WORKSPACE, ConsoleOpened, ConsoleStart, DESK_WORKSPACE, Profile, live_sessions, open,
    project_of,
};
use super::exit::{self, ExitTarget};
use super::restart::Processes;
use super::resume::SURFACE_VARS;

/// How long a `/exit` may take before the launcher is killed.
pub const EXIT_WAIT: Duration = Duration::from_secs(45);

/// How the ending of sessions waits.
#[derive(Clone, Copy)]
pub struct Ending<'a> {
    /// The machine's processes.
    pub processes: &'a dyn Processes,
    /// How long `/exit` may take.
    pub wait: Duration,
    /// How often that is checked.
    pub poll: Duration,
}

impl std::fmt::Debug for Ending<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ending")
            .field("wait", &self.wait)
            .field("poll", &self.poll)
            .finish_non_exhaustive()
    }
}

impl<'a> Ending<'a> {
    /// The waits a real run uses.
    #[must_use]
    pub const fn new(processes: &'a dyn Processes) -> Self {
        Self {
            processes,
            wait: EXIT_WAIT,
            poll: Duration::from_millis(500),
        }
    }
}

/// A session that was ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ended {
    /// Its session id.
    pub session: String,
    /// Its tab title.
    pub title: String,
    /// Its launcher had to be killed because `/exit` did not end it.
    pub killed: bool,
}

/// What a restart or close did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Restarted {
    /// The sessions ended.
    pub ended: Vec<Ended>,
    /// The tab titles opened again.
    pub opened: Vec<String>,
    /// The host sessions ended (a control restart).
    pub host_sessions: Vec<String>,
    /// What went wrong, one line each; the rest was still done.
    pub problems: Vec<String>,
}

/// The live session of `role` to act on: the one named by `name` (a tab title or a session id), else the caller's own
/// when it is one of them, else the newest.
///
/// # Errors
///
/// Fails when none runs or `name` matches none; the message lists the live titles.
pub fn select(
    store: &mut Store,
    role: Role,
    name: Option<&str>,
    own: Option<&str>,
) -> Result<SessionRow> {
    let live = live_sessions(store, role)?;
    let kind = Profile::of(role).name;
    let titles = || {
        live.iter()
            .map(|row| row.rc_name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if live.is_empty() {
        bail!("no {kind} runs");
    }
    if let Some(name) = name {
        return live
            .iter()
            .find(|row| row.rc_name == name || row.id == name)
            .cloned()
            .with_context(|| format!("no {kind} `{name}` runs; live: {}", titles()));
    }
    own.and_then(|own| live.iter().find(|row| row.id == own))
        .or_else(|| live.first())
        .cloned()
        .with_context(|| format!("no {kind} runs"))
}

/// The session id of the process this runs in, when it is a desk or a console.
#[must_use]
pub fn own_session() -> Option<String> {
    std::env::var(ENV_SESSION).ok().filter(|id| !id.is_empty())
}

enum Launcher {
    Gone,
    Alive,
    Unknown(String),
}

fn launcher_state(row: &SessionRow, processes: &dyn Processes) -> Launcher {
    let Some(pid) = row.launcher_pid else {
        return Launcher::Gone;
    };
    if let Some(recorded) = row.launcher()
        && proc::recorded_liveness(&recorded) != Liveness::Alive
    {
        return Launcher::Gone;
    }
    match processes.alive(pid) {
        Ok(true) => Launcher::Alive,
        Ok(false) => Launcher::Gone,
        Err(error) => Launcher::Unknown(error),
    }
}

/// Whether this process descends from `pid` (so ending `pid` would end this process too).
fn runs_under(processes: &dyn Processes, pid: u32) -> bool {
    let seen = processes.seen();
    let own = std::process::id();
    let mut current = seen
        .iter()
        .find(|item| item.pid == own)
        .and_then(|item| item.parent);
    for _ in 0..=seen.len() {
        let Some(at) = current else {
            return false;
        };
        if at == pid {
            return true;
        }
        current = seen
            .iter()
            .find(|item| item.pid == at)
            .and_then(|item| item.parent);
    }
    false
}

/// Ends `rows`: headwork's exit ladder into each pane whose `claude` runs (a plain `/exit` for a row with none
/// recorded), a wait for the launchers, then a kill of the launcher of each that stayed.
///
/// A row is marked ended and its pane closed only when its launcher is gone or was killed; one that could not be
/// ended (a failed kill, an unreadable liveness, a launcher this very process runs under) is left running and
/// named in `problems`. Returns the rows that ended.
///
/// # Errors
///
/// Returns a store failure.
pub fn end(
    store: &mut Store,
    env: &Env<'_>,
    ending: Ending<'_>,
    rows: &[SessionRow],
    problems: &mut Vec<String>,
) -> Result<Vec<Ended>> {
    let host = env.host;
    let mut targets: Vec<ExitTarget<'static>> = Vec::new();
    for row in rows {
        if let Some(target) = ExitTarget::of_session(env.home, None, row) {
            targets.push(target);
        } else if let Some(surface) = row.host_surface.as_deref().map(|s| SurfaceId(s.to_owned())) {
            let typed = host
                .send_text(&surface, "/exit")
                .and_then(|()| host.send_key(&surface, Key::Enter));
            if let Err(error) = typed {
                problems.push(format!(
                    "could not type /exit into {}: {error}",
                    row.rc_name
                ));
            }
        }
    }
    if !targets.is_empty() {
        exit::ask(store, env, ExitMode::Outside, &targets)?;
    }
    let deadline = Instant::now() + ending.wait;
    while rows
        .iter()
        .any(|row| matches!(launcher_state(row, ending.processes), Launcher::Alive))
        && Instant::now() < deadline
    {
        std::thread::sleep(ending.poll);
    }
    let mut ended = Vec::new();
    for row in rows {
        let mut killed = false;
        match launcher_state(row, ending.processes) {
            Launcher::Gone => {}
            Launcher::Unknown(error) => {
                problems.push(format!(
                    "could not tell whether {} ended: {error}; left as it is",
                    row.rc_name
                ));
                continue;
            }
            Launcher::Alive => {
                let Some(pid) = row.launcher_pid else {
                    continue;
                };
                if runs_under(ending.processes, pid) {
                    problems.push(format!(
                        "{} did not end on /exit and this process runs under it, so it was not killed",
                        row.rc_name
                    ));
                    continue;
                }
                if let Err(error) = ending.processes.kill(pid) {
                    problems.push(format!("could not end {}: {error}", row.rc_name));
                    continue;
                }
                killed = true;
            }
        }
        store.session_ended(&row.id, None)?;
        if let Some(surface) = row.host_surface.as_deref()
            && let Err(error) = host.close_surface(&SurfaceId(surface.to_owned()))
        {
            problems.push(format!(
                "could not close the pane of {}: {error}",
                row.rc_name
            ));
        }
        ended.push(Ended {
            session: row.id.clone(),
            title: row.rc_name.clone(),
            killed,
        });
    }
    Ok(ended)
}

fn start_again(
    env: &Env<'_>,
    store: &mut Store,
    row: &SessionRow,
    role: Role,
    fresh: bool,
) -> Result<ConsoleOpened> {
    let mut start = ConsoleStart::for_role(env.config, role);
    start.new = true;
    start.title = Some(row.rc_name.clone());
    if !fresh {
        start.resume = true;
        start.continue_session = Some(row.id.clone());
    }
    if let Some(dir) = store.session_dir(&row.id)? {
        start.project = project_of(env.home, &store.projects()?, &dir);
    }
    open(env.home, store, env.host, env.exe, &start)
}

/// Closes `row`: ends it and opens nothing.
///
/// # Errors
///
/// Fails when the store fails; a session that could not be ended is named in the problems.
pub fn close(
    store: &mut Store,
    env: &Env<'_>,
    ending: Ending<'_>,
    row: &SessionRow,
) -> Result<Restarted> {
    let mut problems = Vec::new();
    let ended = end(store, env, ending, std::slice::from_ref(row), &mut problems)?;
    Ok(Restarted {
        ended,
        opened: Vec::new(),
        host_sessions: Vec::new(),
        problems,
    })
}

/// Fails, before anything is ended, when the host session a desk or console of `role` opens in cannot be reached or may
/// not be created from this process. From an administrator console any failure to tell counts; elsewhere it does not, so
/// a broken session can still be restarted.
fn ensure_can_reopen(host: &dyn TerminalHost, role: Role) -> Result<()> {
    let session = host
        .control_session()
        .unwrap_or_else(|| Profile::of(role).workspace.to_owned());
    match host.check_can_open(None, &session) {
        Err(error) if error.forbids_fallback() || host.would_hide_sessions() => {
            Err(error).context("nothing was ended")
        }
        _ => Ok(()),
    }
}

/// Whether the host session `row` opens in again is still there once its pane closes: that session holds another pane, or
/// is the shared control session while the pane lies in another one.
fn keeps_its_session(host: &dyn TerminalHost, row: &SessionRow) -> Result<bool> {
    let (Some(workspace), Some(surface)) = (&row.host_workspace, &row.host_surface) else {
        return Ok(false);
    };
    let session = workspace
        .split_once('#')
        .map_or(workspace.as_str(), |(session, _)| session);
    if host
        .control_session()
        .is_some_and(|shared| shared != session)
    {
        return Ok(true);
    }
    Ok(host
        .surfaces(&WorkspaceId(session.to_owned()))?
        .iter()
        .any(|other| other.as_str() != surface))
}

/// Restarts `row` of `role` in a pane with the same title, continuing its conversation unless `fresh`.
///
/// The model and effort are the configured ones (`[desk]`, `[console]`), not what the old session was started with.
///
/// # Errors
///
/// Fails when the host is down or the session cannot be opened again from this process (nothing is ended then), the
/// session could not be ended (it keeps running, so no second one is opened on its conversation), or it ended and could
/// not be opened again.
pub fn restart(
    store: &mut Store,
    env: &Env<'_>,
    ending: Ending<'_>,
    role: Role,
    row: &SessionRow,
    fresh: bool,
) -> Result<Restarted> {
    env.host
        .ping()
        .context("the terminal host is not running; nothing was restarted")?;
    ensure_can_reopen(env.host, role)?;
    ensure!(
        !env.host.would_hide_sessions() || keeps_its_session(env.host, row)?,
        "not restarting {} from an administrator console, where a session opened again would be hidden: run this from \
         an ordinary terminal; nothing was ended",
        row.rc_name
    );
    let mut problems = Vec::new();
    let ended = end(store, env, ending, std::slice::from_ref(row), &mut problems)?;
    if ended.is_empty() {
        bail!(
            "{} was not ended, so nothing was started: {}",
            row.rc_name,
            problems.join("; ")
        );
    }
    let ConsoleOpened::Opened { title, .. } = start_again(env, store, row, role, fresh)
        .with_context(|| format!("{} was ended but did not start again", row.rc_name))?
    else {
        bail!("{} was ended but did not start again", row.rc_name);
    };
    Ok(Restarted {
        ended,
        opened: vec![title],
        host_sessions: Vec::new(),
        problems,
    })
}

/// Restarts the whole control place.
///
/// Every live desk and console is ended, the host's control sessions are ended, and
/// each one that ended is opened again, oldest first, with its title and conversation. A step that fails is named in
/// the problems and the rest still runs.
///
/// # Errors
///
/// Fails when the host is down or the sessions cannot be opened again from this process (nothing is ended then), or the
/// store fails.
pub fn restart_control(store: &mut Store, env: &Env<'_>, ending: Ending<'_>) -> Result<Restarted> {
    env.host
        .ping()
        .context("the terminal host is not running; nothing was restarted")?;
    ensure!(
        !env.host.would_hide_sessions(),
        "not restarting from an administrator console, where the sessions opened again would be hidden: run this from \
         an ordinary terminal; nothing was ended"
    );
    let mut rows = Vec::new();
    for role in [Role::Desk, Role::Console] {
        rows.extend(
            live_sessions(store, role)?
                .into_iter()
                .rev()
                .map(|row| (role, row)),
        );
    }
    for (role, _) in &rows {
        ensure_can_reopen(env.host, *role)?;
    }
    let mut problems = Vec::new();
    let only: Vec<SessionRow> = rows.iter().map(|(_, row)| row.clone()).collect();
    let ended = end(store, env, ending, &only, &mut problems)?;
    let host_sessions = match env
        .host
        .end_control_sessions(&[DESK_WORKSPACE, CONSOLE_WORKSPACE])
    {
        Ok(names) => names,
        Err(error) => {
            problems.push(format!("could not end the control sessions: {error}"));
            Vec::new()
        }
    };
    if let Err(error) = super::place::record_host_events(store, env.host, Actor::User, None) {
        problems.push(format!("could not record the host's events: {error:#}"));
    }
    let mut opened = Vec::new();
    for (role, row) in &rows {
        if !ended.iter().any(|done| done.session == row.id) {
            problems.push(format!(
                "{} was not ended, so it was not opened again",
                row.rc_name
            ));
            continue;
        }
        match start_again(env, store, row, *role, false) {
            Ok(ConsoleOpened::Opened { title, .. }) => opened.push(title),
            Ok(_) => problems.push(format!("{} was not opened again", row.rc_name)),
            Err(error) => problems.push(format!("{} did not start again: {error:#}", row.rc_name)),
        }
    }
    Ok(Restarted {
        ended,
        opened,
        host_sessions,
        problems,
    })
}

/// What a detached run does to a desk or a console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    /// End it and open it again; `fresh` starts a new conversation.
    Restart {
        /// Start a new conversation instead of continuing the old one.
        fresh: bool,
    },
    /// End it and open nothing.
    Close,
}

/// The arguments of the detached `headwork` that runs `verb` on the session `id` of `role`.
#[must_use]
pub fn detached_args(role: Role, id: &str, verb: Verb) -> Vec<String> {
    let mut words = vec![Profile::of(role).command.to_owned()];
    match verb {
        Verb::Restart { fresh } => {
            words.push("--restart".to_owned());
            words.push(id.to_owned());
            if fresh {
                words.push("--fresh".to_owned());
            }
        }
        Verb::Close => {
            words.push("--close".to_owned());
            words.push(id.to_owned());
        }
    }
    words.push("--now".to_owned());
    words
}

/// The arguments of the detached `headwork control restart`.
#[must_use]
pub fn control_restart_args() -> Vec<String> {
    ["control", "restart", "--now"]
        .map(ToOwned::to_owned)
        .to_vec()
}

/// The command that runs `args` of `headwork` detached: no surface variables, so it outlives the pane it ends.
#[must_use]
pub fn detached_command(env: &Env<'_>, args: &[String]) -> std::process::Command {
    let mut process = std::process::Command::new(env.exe);
    process
        .args(args)
        .arg("--home")
        .arg(env.home.root())
        .current_dir(env.home.root());
    for var in SURFACE_VARS {
        process.env_remove(var);
    }
    process
}

/// Starts `headwork <args> --home <home>` detached, appending its output to `<home>/control.log`, and records the
/// `detached` event. Returns its process id.
///
/// # Errors
///
/// Fails when the log cannot be opened, the process does not start, or the store fails.
pub fn start_detached(store: &Store, env: &Env<'_>, args: &[String]) -> Result<u32> {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env.home.root().join("control.log"))
        .context("opening control.log")?;
    let (pid, _) = proc::spawn_detached_to(
        &mut detached_command(env, args),
        log.try_clone()?.into(),
        log.into(),
    )?;
    store.append_event(
        env.actor,
        None,
        None,
        "detached",
        &serde_json::json!({ "command": args.first(), "args": args, "pid": pid, "reason": "it ends the pane it was started in" }),
    )?;
    Ok(pid)
}

/// The text a finished run prints: one line per step.
#[must_use]
pub fn render(done: &Restarted) -> String {
    let mut lines = Vec::new();
    for ended in &done.ended {
        lines.push(format!(
            "ended {}{}",
            ended.title,
            if ended.killed {
                " (killed: /exit did not end it)"
            } else {
                ""
            }
        ));
    }
    for name in &done.host_sessions {
        lines.push(format!("ended the host session {name}"));
    }
    for title in &done.opened {
        lines.push(format!("opened {title}"));
    }
    for problem in &done.problems {
        lines.push(format!("problem: {problem}"));
    }
    lines.join("\n")
}
