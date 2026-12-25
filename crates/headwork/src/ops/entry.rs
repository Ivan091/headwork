//! `headwork control`: one entry point over the desk and the console (`docs/operations.md`, "Control").
//!
//! [`enter`] focuses the newest live desk and console or opens the missing ones (every one new with `--new`), [`status()`]
//! gathers the block that says what runs and what waits on the user, [`focus_title`] focuses one session by its tab
//! title, and [`attach_plan`] decides whether the calling terminal becomes the host's control session.

use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use headwork_adapters::host::TerminalHost;
use headwork_core::wip::ColumnKey;
use headwork_core::{Config, Role, TaskStatus};
use headwork_store::{AskId, SessionRow, Store};
use serde::Serialize;

use super::console::{self, ConsoleOpened, ConsoleStart, Profile, live_sessions};
use super::{Env, digest, kanban, needs_you, status};

/// How long a session may stay without a hook event and still read as working, in seconds.
const WORKING_WINDOW_S: u64 = 120;

/// What `control` did for one of the two sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entered {
    /// `desk` or `console`.
    pub role: String,
    /// What opening or focusing it did.
    #[serde(flatten)]
    pub result: ConsoleOpened,
}

impl Entered {
    /// The line that says what happened.
    #[must_use]
    pub fn line(&self) -> String {
        match &self.result {
            ConsoleOpened::Opened { title, .. } => format!("opened the {}: {title}", self.role),
            ConsoleOpened::Focused { session } => {
                format!("focused the {} (session {session})", self.role)
            }
            ConsoleOpened::Running { session } => {
                format!(
                    "the {} runs in a terminal headwork cannot focus (session {session})",
                    self.role
                )
            }
        }
    }
}

/// Focuses the newest live desk and the newest live console, opening each that does not run; with `new`, opens a fresh
/// pair. Each uses its own profile defaults, `[desk]` and `[console]`.
///
/// # Errors
///
/// Returns the failure of the first open or focus; what was done before it stays done and comes back in the error text.
pub fn enter(
    env: &Env<'_>,
    store: &mut Store,
    new: bool,
    mut done: impl FnMut(&Entered),
) -> Result<Vec<Entered>> {
    let mut entered = Vec::new();
    for role in [Role::Desk, Role::Console] {
        let start = ConsoleStart {
            new,
            ..ConsoleStart::for_role(env.config, role)
        };
        let result = console::open(env.home, store, env.host, env.exe, &start)?;
        let step = Entered {
            role: Profile::of(role).name.to_owned(),
            result,
        };
        done(&step);
        entered.push(step);
    }
    Ok(entered)
}

/// One live desk or console, as the status block lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionLine {
    /// The tab title.
    pub title: String,
    /// `desk` or `console`.
    pub role: String,
    /// `working`, `idle` or `asking`.
    pub state: String,
    /// Seconds since it started.
    pub age_s: u64,
}

/// An ask that waits on the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AskLine {
    /// The task the ask belongs to; none for an ask without a task.
    pub task: Option<String>,
    /// The question, its options and how to answer, for one headwork asks itself and no session's dialog shows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
}

/// What `control` shows: what runs and what waits on the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    /// The live desks and consoles, newest first within each role.
    pub sessions: Vec<SessionLine>,
    /// The asks waiting on the user, oldest first.
    pub asks: Vec<AskLine>,
    /// Tasks holding an In progress place.
    pub in_progress: usize,
    /// The In progress limit, when there is one.
    pub limit: Option<u32>,
    /// Tasks waiting in the queue.
    pub queued: usize,
    /// How many items the "Needs you" digest holds.
    pub needs_you: usize,
}

impl Status {
    /// The block as text.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text = String::new();
        if self.sessions.is_empty() {
            text.push_str("no desk or console runs\n");
        }
        for line in &self.sessions {
            let _ = writeln!(
                text,
                "{}  {}  {}  {}",
                line.title,
                line.role,
                line.state,
                headwork_core::digest::age(line.age_s)
            );
        }
        if self.asks.is_empty() {
            text.push_str("asks waiting: 0\n");
        } else {
            let names: Vec<&str> = self
                .asks
                .iter()
                .map(|ask| ask.task.as_deref().unwrap_or("(no task)"))
                .collect();
            let _ = writeln!(
                text,
                "asks waiting: {} ({})",
                self.asks.len(),
                names.join(", ")
            );
            for question in self.asks.iter().filter_map(|ask| ask.question.as_deref()) {
                let _ = writeln!(text, "- {question}");
            }
        }
        let limit = self
            .limit
            .map_or_else(|| "-".to_owned(), |limit| limit.to_string());
        let _ = writeln!(
            text,
            "In progress {}/{limit} · {} queued",
            self.in_progress, self.queued
        );
        let _ = writeln!(text, "Needs you: {} items", self.needs_you);
        text
    }
}

/// The status block as the store and the config give it now.
///
/// # Errors
///
/// Returns the store's failure.
pub fn status(store: &mut Store, config: &Config) -> Result<Status> {
    let mut sessions = Vec::new();
    for role in [Role::Desk, Role::Console] {
        for row in live_sessions(store, role)? {
            sessions.push(session_line(store, role, &row)?);
        }
    }
    let board = store.board(false)?;
    let own: Vec<(AskId, String)> = store
        .needs_you_asks()?
        .iter()
        .map(|ask| (ask.id, needs_you::notice(ask)))
        .collect();
    let question = |id: AskId| {
        own.iter()
            .find(|(ask, _)| *ask == id)
            .map(|(_, text)| text.clone())
    };
    let mut asks: Vec<(String, AskLine)> = Vec::new();
    for entry in &board.tasks {
        for ask in &entry.asks {
            asks.push((
                ask.created_at.clone(),
                AskLine {
                    task: Some(entry.task.name.to_string()),
                    question: question(ask.id),
                },
            ));
        }
    }
    for ask in &board.other_asks {
        asks.push((
            ask.created_at.clone(),
            AskLine {
                task: None,
                question: question(ask.id),
            },
        ));
    }
    asks.sort_by(|left, right| left.0.cmp(&right.0));
    let queued = status::status(store, false, &config.usage)?
        .iter()
        .filter(|line| line.status == TaskStatus::Queued)
        .count();
    let wip = kanban::wip(store)?;
    let needs_you = {
        let digest = digest::digest(store, config)?;
        digest.lines.len() + digest.more + digest.decided.len()
    };
    Ok(Status {
        sessions,
        asks: asks.into_iter().map(|(_, ask)| ask).collect(),
        in_progress: wip.count(ColumnKey::InProgress),
        limit: wip
            .limit(ColumnKey::InProgress)
            .map(std::num::NonZeroU32::get),
        queued,
        needs_you,
    })
}

fn session_line(store: &Store, role: Role, row: &SessionRow) -> Result<SessionLine> {
    let asking = store.session_waiting_marked(&row.id)? || store.dialog_ask_waits(&row.id)?;
    let state = if asking {
        "asking"
    } else if store.session_quiet_s(&row.id)? <= WORKING_WINDOW_S {
        "working"
    } else {
        "idle"
    };
    Ok(SessionLine {
        title: row.rc_name.clone(),
        role: Profile::of(role).name.to_owned(),
        state: state.to_owned(),
        age_s: store.session_age_s(&row.id)?,
    })
}

/// Focuses the live desk or console whose tab title is `title`.
///
/// # Errors
///
/// Fails when no live session has that title, naming the live titles, or when the host refuses the focus.
pub fn focus_title(store: &mut Store, host: &dyn TerminalHost, title: &str) -> Result<Entered> {
    let mut live_titles = Vec::new();
    for role in [Role::Desk, Role::Console] {
        for row in live_sessions(store, role)? {
            if row.rc_name == title {
                let result = console::focus_session_of(store, host, role, &row.id)?;
                return Ok(Entered {
                    role: Profile::of(role).name.to_owned(),
                    result,
                });
            }
            live_titles.push(row.rc_name);
        }
    }
    if live_titles.is_empty() {
        bail!("no desk or console `{title}` runs");
    }
    bail!(
        "no desk or console `{title}` runs; live: {}",
        live_titles.join(", ")
    )
}

/// What `control` does with the terminal at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    /// Nothing: no flag, host or place calls for it.
    Nothing,
    /// The terminal becomes a client of this host session.
    Session(String),
    /// The terminal is inside the host already; the user switches to this session.
    Switch(String),
}

/// Decides the last step of `control`.
///
/// Attach when the host keeps one control session, the process is outside the host (`inside_host` false), and neither
/// `--no-attach` nor `--json` was given; inside the host name the session to switch to; otherwise nothing.
#[must_use]
pub fn attach_plan(
    host: &dyn TerminalHost,
    inside_host: bool,
    no_attach: bool,
    json: bool,
) -> Attach {
    if no_attach || json {
        return Attach::Nothing;
    }
    match host.control_session() {
        None => Attach::Nothing,
        Some(session) if inside_host => Attach::Switch(session),
        Some(session) => Attach::Session(session),
    }
}

/// Whether the `ZELLIJ` variable says this process runs inside the host.
#[must_use]
pub fn inside_host(variable: Option<&std::ffi::OsStr>) -> bool {
    variable.is_some_and(|value| !value.is_empty())
}

/// Does what the attach plan says: nothing, a line naming the session to switch to, or the foreground attach.
///
/// # Errors
///
/// Fails when the line cannot be written or the host cannot attach the terminal.
pub fn finish(host: &dyn TerminalHost, plan: &Attach, out: &mut impl std::io::Write) -> Result<()> {
    match plan {
        Attach::Nothing => {}
        Attach::Switch(session) => writeln!(out, "switch to the Zellij session {session}")?,
        Attach::Session(session) => {
            out.flush()?;
            host.attach_terminal(session)
                .with_context(|| format!("attaching to {session}"))?;
        }
    }
    Ok(())
}
