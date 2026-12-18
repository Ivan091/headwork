//! Restarting and closing the control sessions: the desks and the consoles, one at a time or all of `headwork-control`.
//!
//! A restart ends the session's Claude with `/exit` (killing the launcher when it does not end in time), then opens it
//! again in a pane under the same title, continuing its conversation (`--continue-session`) or, with `fresh`, starting a
//! new one. A close stops after the end. `restart_control` ends every desk and console, ends the host's control
//! sessions (so a broken Zellij session or its server is made again, and desks and consoles still in the older
//! `headwork-desk` and `headwork-console` sessions move into `headwork-control`), and opens each one again.
//!
//! The session that asks may be one of those it ends, so the commands run detached ([`start_detached`]) as park and
//! restart do. Task sessions are never touched.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::host::{Key, SurfaceId, TerminalHost};
use headwork_adapters::proc;
use headwork_adapters::runtime::ENV_SESSION;
use headwork_core::{Actor, Role};
use headwork_store::{SessionRow, Store};
use serde::Serialize;

use super::Env;
use super::console::{ConsoleOpened, ConsoleStart, Profile, live_sessions, open, project_of};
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
    Ok(own
        .and_then(|own| live.iter().find(|row| row.id == own))
        .or_else(|| live.first())
        .cloned()
        .unwrap_or_else(|| live[0].clone()))
}

/// The session id of the process this runs in, when it is a desk or a console.
#[must_use]
pub fn own_session() -> Option<String> {
    std::env::var(ENV_SESSION).ok().filter(|id| !id.is_empty())
}

/// Ends `rows`: `/exit` into each pane, a wait for the launchers, a kill for those left, then the pane closed and the
/// row marked ended.
///
/// # Errors
///
/// Returns a store failure.
pub fn end(
    store: &mut Store,
    host: &dyn TerminalHost,
    ending: Ending<'_>,
    rows: &[SessionRow],
    problems: &mut Vec<String>,
) -> Result<Vec<Ended>> {
    for row in rows {
        if let Some(surface) = row.host_surface.as_deref().map(|s| SurfaceId(s.to_owned())) {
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
    let deadline = Instant::now() + ending.wait;
    let alive = |row: &SessionRow| {
        row.launcher_pid
            .is_some_and(|pid| ending.processes.alive(pid).unwrap_or(false))
    };
    while rows.iter().any(alive) && Instant::now() < deadline {
        std::thread::sleep(ending.poll);
    }
    let mut ended = Vec::new();
    for row in rows {
        let mut killed = false;
        if alive(row)
            && let Some(pid) = row.launcher_pid
        {
            killed = true;
            if let Err(error) = ending.processes.kill(pid) {
                problems.push(format!("could not end {}: {error}", row.rc_name));
            }
        }
        store.session_ended(&row.id, None)?;
        if let Some(surface) = row.host_surface.as_deref() {
            host.close_surface(&SurfaceId(surface.to_owned())).ok();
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
    let mut start = match role {
        Role::Desk => ConsoleStart::desk_from_config(&env.config.desk),
        Role::Console | Role::Worker => ConsoleStart::from_config(&env.config.console),
    };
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
/// Fails when the host is down or the store fails.
pub fn close(
    store: &mut Store,
    env: &Env<'_>,
    ending: Ending<'_>,
    row: &SessionRow,
) -> Result<Restarted> {
    let mut problems = Vec::new();
    let ended = end(
        store,
        env.host,
        ending,
        std::slice::from_ref(row),
        &mut problems,
    )?;
    Ok(Restarted {
        ended,
        opened: Vec::new(),
        host_sessions: Vec::new(),
        problems,
    })
}

/// Restarts `row` of `role` in a pane with the same title, continuing its conversation unless `fresh`.
///
/// # Errors
///
/// Fails when the host is down (nothing is ended then) or the session cannot be opened again.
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
    let mut problems = Vec::new();
    let ended = end(
        store,
        env.host,
        ending,
        std::slice::from_ref(row),
        &mut problems,
    )?;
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

/// Restarts the whole control place: every live desk and console is ended, the host's control sessions are ended, and
/// each desk and console is opened again, oldest first, with its title and conversation.
///
/// # Errors
///
/// Fails when the host is down (nothing is ended then) or the store fails.
pub fn restart_control(store: &mut Store, env: &Env<'_>, ending: Ending<'_>) -> Result<Restarted> {
    env.host
        .ping()
        .context("the terminal host is not running; nothing was restarted")?;
    let mut rows = Vec::new();
    for role in [Role::Desk, Role::Console] {
        rows.extend(
            live_sessions(store, role)?
                .into_iter()
                .rev()
                .map(|row| (role, row)),
        );
    }
    let mut problems = Vec::new();
    let only: Vec<SessionRow> = rows.iter().map(|(_, row)| row.clone()).collect();
    let ended = end(store, env.host, ending, &only, &mut problems)?;
    let host_sessions = env
        .host
        .end_control_sessions()
        .context("ending the control sessions")?;
    super::place::record_host_events(store, env.host, Actor::User, None)?;
    let mut opened = Vec::new();
    for (role, row) in &rows {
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
