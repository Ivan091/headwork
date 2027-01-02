//! The Zellij host (zellij 0.46, Windows and macOS), driven through its command line.
//!
//! One Zellij session is one headwork workspace, and Zellij panes are headwork's panes and surfaces. Every pane id is
//! `<session>:<n>`, where `n` is the number of the Zellij pane (`terminal_<n>`). With `zellij_sessions = "project"`
//! a project's workspaces are tabs of one session named after the project, with ids `<session>#<tab_id>`; with
//! `"one"` every project's workspaces, the desk and the consoles are tabs of the session [`ALL_SESSION`]. An id
//! without `#` still names a whole session, so sessions made before a switch keep working. A session with no client
//! attached makes no tab, so a tab is made under a hidden client headwork starts and ends around `new-tab`.
//! Sessions are made on demand with `zellij attach -b` and addressed with `zellij -s <session>`, which works from any
//! shell. A command that must act on one pane (`run`, which has no pane option) gets the pane's number in
//! `ZELLIJ_PANE_ID`. Zellij keeps only a title per pane, so the label a program was started with is kept in one file per
//! pane. The table of every trait method and the Zellij call behind it is in `docs/zellij.md`.

use headwork_core::names::is_item_session_name;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

use crate::timed::{self, TimedError};

use super::{
    AgentId, Choice, Cursor, HostError, HostEvent, Key, Pane, PaneId, PaneTree, Screen,
    SidebarState, SidebarStatus, SurfaceId, SurfaceState, Target, TerminalHost, UnreachableSession,
    UnreadSession, Workspace, WorkspaceId, command_line, end_session_command,
};

/// Runs Zellij commands and returns what they printed.
pub trait Runner: std::fmt::Debug {
    /// Runs `zellij <args>`. With `pane`, the command runs as if from that pane (`ZELLIJ_PANE_ID`); without it, no
    /// Zellij variable of this process reaches it.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    #[track_caller]
    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError>;

    /// Starts a detached session `session` whose first pane is a shell in `cwd`, with this process's environment minus
    /// [`variables_to_drop`]: the server and every pane of the session inherit it.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    #[track_caller]
    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError>;

    /// Runs `zellij attach <session>` in the foreground, with this process's terminal, and returns when the client ends.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    fn attach_foreground(&self, session: &str) -> Result<(), HostError> {
        Err(HostError::Missing(format!(
            "this runner cannot attach the terminal to {session}"
        )))
    }

    /// Starts a client of `session` that nobody sees (`zellij attach <session>` with a hidden console), so commands
    /// that need a client, such as `new-tab`, take effect. The client ends when the returned [`Client`] drops.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start, and [`HostError::Failed`] when the pty cannot open.
    fn hidden_client(&self, session: &str) -> Result<Client, HostError>;

    /// Gives `session` one Enter of client input: starts a client of it under a pty of `TOUCH_COLUMNS` by
    /// `TOUCH_ROWS`, waits until `list-clients` shows one more client than before (at most `wait`), writes `\r`,
    /// ends the client and waits for it to exit.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] or [`HostError::Failed`] when the pty or the client cannot start, and
    /// [`HostError::Missing`] when the client never attached.
    fn touch_client(&self, session: &str, wait: Duration) -> Result<(), HostError>;

    /// Creates `session` with the layout file `layout` through a client nobody sees, its first pane in `cwd`, with the
    /// environment [`Runner::attach`] gives a server. The client ends when the returned [`Client`] drops; the session
    /// stays. A session made by `attach -b` instead leaves its plugins waiting for a permission for good.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start, [`HostError::Failed`] when the pty cannot open and
    /// [`HostError::Missing`] for a runner that cannot do it.
    fn attach_with_layout(
        &self,
        session: &str,
        cwd: &Path,
        layout: &Path,
    ) -> Result<Client, HostError> {
        let _ = (cwd, layout);
        Err(HostError::Missing(format!(
            "this runner cannot create {session} with a layout"
        )))
    }

    /// Runs `zellij <args>` for at most `deadline`; a command that runs longer is killed and counts as done, because
    /// `zellij pipe` may block long after its message was delivered.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Run`] when the program cannot start and [`HostError::Failed`] when it exits with a failure.
    #[track_caller]
    fn send(&self, args: &[&str], deadline: Duration) -> Result<(), HostError> {
        let _ = deadline;
        self.run(None, args).map(drop)
    }

    /// Whether a session this process created would be hidden from ordinary processes, so none may be created.
    fn would_hide_sessions(&self) -> bool {
        false
    }

    /// How a user's terminal names the Zellij program.
    fn program_name(&self) -> String {
        "zellij".to_owned()
    }

    /// The name Zellij's cache keeps for the session listed under the socket id `id`; `None` when it does not tell.
    fn cached_session_name(&self, id: &str) -> Option<String> {
        let _ = id;
        None
    }
}

/// What an unreachable session listed under a socket id has to be for it to count as a given name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Match {
    ByName,
    Possibly,
}

/// Why a session's listing failed.
#[derive(Debug, Clone)]
struct Unread {
    reason: String,
    timed_out: bool,
}

impl Unread {
    fn error(self, session: &str) -> HostError {
        HostError::Unreadable {
            session: session.to_owned(),
            reason: self.reason,
            timed_out: self.timed_out,
        }
    }
}

/// A session listed under a socket id that did not answer: refused, or `unread` for another reason.
#[derive(Debug)]
struct SilentId {
    id: String,
    cached: Option<String>,
    unread: Option<Unread>,
}

/// Whether `name` has the shape of a socket id, which `list-sessions` may show in place of a session's name.
fn is_session_id(name: &str) -> bool {
    name.len() == 12 && name.chars().all(|c| c.is_ascii_hexdigit())
}

/// Parses the session's name from Zellij's `session-metadata.kdl`.
#[must_use]
pub fn parse_metadata_name(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("name \"")?
            .strip_suffix('"')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    })
}

/// Whether Zellij refused a command because an administrator console started the session.
fn is_access_denied(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("administrator console")
        || (message.contains("cannot connect to the session")
            && message.contains("access is denied"))
}

/// Whether `error` is Zellij's refusal of [`is_access_denied`].
fn is_denial(error: &HostError) -> bool {
    matches!(error, HostError::Failed { message, .. } if is_access_denied(message))
}

/// The width of the pty a touch runs in; wide enough that the client never shrinks the session's view.
const TOUCH_COLUMNS: u16 = 500;

/// The height of the pty a touch runs in.
const TOUCH_ROWS: u16 = 200;

/// How long a touch may take in all before it is reported as failed.
pub const TOUCH_WAIT: Duration = Duration::from_secs(8);

/// The file in a session's label folder that records a successful touch; `Zellij::touch` skips a session that has it, so
/// a session is touched once in its life, because every touch sends the session's focused pane focus events a running
/// Claude may answer with a terminal
/// query, and the reply then lands in its prompt as typed text. A reset of the session removes the folder and the marker.
const TOUCHED_MARKER: &str = ".entered";

/// The least time between two touches of one session by one process.
const TOUCH_DEBOUNCE: Duration = Duration::from_secs(1);

/// How long a session the tick could not touch (a client is attached, the client lookup failed or the touch failed) is
/// left alone before the tick looks at it again.
const TOUCH_RETRY: Duration = Duration::from_secs(3600);

/// How long the pane of a `zellij run` that printed no pane id is looked for.
const RUN_LOOKUP: Duration = Duration::from_secs(2);

/// How long a question Zellij answers late is asked again in all.
///
/// The pane or tab of a command it answered late is looked for as long. Zellij waits one second for an action, says
/// its outcome is unknown and still carries it out later.
pub const LATE_WAIT: Duration = Duration::from_secs(15);

/// The first pause before a late question is asked again; every further one is twice as long, up to [`LATE_PAUSE_MOST`].
const LATE_PAUSE: Duration = Duration::from_millis(200);

/// The longest pause between two askings of a late question.
const LATE_PAUSE_MOST: Duration = Duration::from_secs(2);

/// What Zellij prints when it did not wait for the end of what it was asked.
const LATE_ANSWERS: [&str; 3] = [
    "outcome is unknown",
    "Timeout listing panes",
    "Timeout listing tabs",
];

/// The time a [`Zellij`] waits by, so a test need not sleep.
pub trait Clock: std::fmt::Debug + Send + Sync {
    /// The time since some fixed moment.
    fn now(&self) -> Duration;

    /// Waits for `pause`.
    fn sleep(&self, pause: Duration);
}

/// The machine's own time.
#[derive(Debug)]
struct MachineClock(std::time::Instant);

impl Clock for MachineClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, pause: Duration) {
        std::thread::sleep(pause);
    }
}

/// `error` as [`HostError::TimedOut`] when it is one of Zellij's [`LATE_ANSWERS`].
fn late(error: HostError) -> HostError {
    if let HostError::Failed { command, message } = &error
        && LATE_ANSWERS.iter().any(|late| message.contains(late))
    {
        return HostError::TimedOut {
            command: command.clone(),
            message: message.clone(),
        };
    }
    error
}

/// The event kind of a session that got its keypress.
const EVENT_TOUCHED: &str = "host-session-touched";

/// The event kind of a touch that failed.
const EVENT_TOUCH_FAILED: &str = "host-touch-failed";

/// The event kind of a whole-session close that was not done because the session is shared (a project's or
/// `headwork-control`).
pub const EVENT_SHARED_SESSION_KEPT: &str = "host-shared-session-kept";

/// The event kind of a `kill-session` or `delete-session` this host sent, with the session and the operation.
pub const EVENT_SESSION_CLOSED: &str = "host-session-closed";

/// A hidden Zellij client from [`Runner::hidden_client`]; dropping it ends the process and waits for it.
#[derive(Debug)]
pub struct Client {
    child: Option<std::process::Child>,
    _pty: Option<PtyClient>,
    on_end: Option<OnEnd>,
}

/// What a [`Client::watched`] runs when it ends.
struct OnEnd(Box<dyn FnOnce()>);

impl std::fmt::Debug for OnEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnEnd")
    }
}

impl Client {
    /// A client with no process of its own, for runners that start none.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            child: None,
            _pty: None,
            on_end: None,
        }
    }

    /// A client with no process of its own that runs `on_end` when it ends, for a runner that records when that is.
    #[must_use]
    pub fn watched(on_end: impl FnOnce() + 'static) -> Self {
        Self {
            child: None,
            _pty: None,
            on_end: Some(OnEnd(Box::new(on_end))),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            drop(child.kill());
            drop(child.wait());
        }
        if let Some(OnEnd(on_end)) = self.on_end.take() {
            on_end();
        }
    }
}

type PtyWriter = std::sync::Arc<std::sync::Mutex<Box<dyn Write + Send>>>;

/// A `zellij attach <session>` client under a pty of `TOUCH_COLUMNS` by `TOUCH_ROWS`: its output is read and its cursor
/// queries answered on a thread, so Zellij never blocks on a full pty; dropping it ends the process and waits for it.
struct PtyClient {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: PtyWriter,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

impl std::fmt::Debug for PtyClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PtyClient").finish_non_exhaustive()
    }
}

impl Drop for PtyClient {
    fn drop(&mut self) {
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// The file name of the sidebar plugin, beside the sidebar layout.
pub const SIDEBAR_PLUGIN_FILE: &str = "zj_radar.wasm";

/// The pipe the sidebar plugin reads states from.
const SIDEBAR_PIPE: &str = "zj_radar.status.v1";

/// How long one `zellij pipe` may block before it is ended.
const PIPE_DEADLINE: Duration = Duration::from_secs(2);

/// The most characters of a sidebar message or task name.
const SIDEBAR_TEXT: usize = 60;

/// The most tasks of one sidebar state the plugin takes.
const SIDEBAR_TASKS: usize = 16;

/// The most characters of a sidebar task's id.
const SIDEBAR_TASK_ID: usize = 32;

/// The most characters of a sidebar task's label.
const SIDEBAR_TASK_LABEL: usize = 64;

/// The sidebar of the sessions this host creates: its layout file, with the plugin file beside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidebar {
    layout: PathBuf,
}

impl Sidebar {
    /// The sidebar whose layout is `layout`.
    #[must_use]
    pub const fn new(layout: PathBuf) -> Self {
        Self { layout }
    }

    /// The layout file.
    #[must_use]
    pub fn layout(&self) -> &Path {
        &self.layout
    }

    /// The plugin file, [`SIDEBAR_PLUGIN_FILE`] beside the layout.
    #[must_use]
    pub fn plugin(&self) -> PathBuf {
        self.layout.with_file_name(SIDEBAR_PLUGIN_FILE)
    }
}

/// How workspaces are grouped into sessions (`[machine] zellij_sessions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grouping {
    PerTask,
    PerProject,
    One,
}

/// How long one Zellij call may take before it is ended and reported as a failure.
const ZELLIJ_TIMEOUT: Duration = Duration::from_secs(60);

pub use super::variables_to_drop;

const PANE_VAR: &str = "ZELLIJ_PANE_ID";

const SESSION_VAR: &str = "ZELLIJ_SESSION_NAME";

/// The MSYS2 switch that stops Git Bash from rewriting POSIX-looking arguments of native programs.
///
/// Only the Zellij CLI call needs it, so `zellij run -- ...` and `action write-chars -- ...` pass their arguments as
/// written. It must never reach a pane: a server or a pane that carries it makes `git -C /s/Code/...` fail. Whatever
/// starts a session's server drops it (`Cli::server_command`), and the launcher and the job runner drop it for the
/// panes of servers that already carry it.
pub const MSYS2_ARG_CONV_VAR: &str = "MSYS2_ARG_CONV_EXCL";

const UTF8_LOCALE: &str = if cfg!(target_os = "macos") {
    "en_US.UTF-8"
} else {
    "C.UTF-8"
};

/// The terminal and locale variables a session's server gets when its creator lacks them.
///
/// A creator without a terminal, such as the tick under launchd, has none, and Zellij does not set `TERM` for its panes,
/// so a pane would otherwise run without color. A variable that is already set and not empty is never in the result;
/// `LANG` is skipped when `LC_ALL` is set.
/// Only Unix machines get any, since Windows terminals set their own.
#[must_use]
pub fn terminal_defaults(is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, &'static str)> {
    if !cfg!(unix) {
        return Vec::new();
    }
    let mut defaults = Vec::new();
    if !is_set("TERM") {
        defaults.push(("TERM", "xterm-256color"));
    }
    if !is_set("COLORTERM") {
        defaults.push(("COLORTERM", "truecolor"));
    }
    if !is_set("LANG") && !is_set("LC_ALL") {
        defaults.push(("LANG", UTF8_LOCALE));
    }
    defaults
}

fn set_in_environment(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

const OWN_VARS: [&str; 3] = [PANE_VAR, SESSION_VAR, "ZELLIJ"];

const BLOCKED_MARK: &str = " \u{b7} needs you: ";

const NO_CLIENT: &str = "No user is attached";

const TAB_BLOCKED: &str = " \u{b7} needs you";

const TAB_MARK: char = '#';

/// How long [`Zellij`] waits for its hidden client to be listed before it gives up on a tab.
const CLIENT_WAIT: Duration = Duration::from_secs(5);

/// How long a session or tab must be listed without a terminal pane before it counts as dead.
const TERMINAL_WAIT: Duration = Duration::from_secs(5);

/// A tab's title without the mark `show_blocked` adds.
#[must_use]
pub fn tab_title(name: &str) -> &str {
    name.strip_suffix(TAB_BLOCKED).unwrap_or(name)
}

/// Splits a workspace id into its session and, for a tab (`<session>#<tab_id>`), the tab's id.
///
/// # Errors
///
/// Returns [`HostError::Missing`] when the part after `#` is not a number.
pub fn workspace_parts(id: &str) -> Result<(&str, Option<u32>), HostError> {
    match id.rsplit_once(TAB_MARK) {
        None => Ok((id, None)),
        Some((session, tab)) => tab.parse().map(|tab| (session, Some(tab))).map_err(|_| {
            HostError::Missing(format!(
                "`{id}` is not a Zellij workspace id (`<session>` or `<session>#<tab_id>`)"
            ))
        }),
    }
}

fn tab_workspace(session: &str, tab: u32) -> WorkspaceId {
    WorkspaceId(format!("{session}{TAB_MARK}{tab}"))
}

/// One tab of `zellij action list-tabs -j`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListedTab {
    tab_id: u32,
    #[serde(default)]
    position: u32,
    #[serde(default)]
    name: String,
}

/// Parses `zellij action list-tabs -j`.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_tabs(text: &str) -> Result<Vec<ListedTab>, serde_json::Error> {
    serde_json::from_str(text)
}

/// The variables of this process that the server of the session `args` attach to must not get.
fn inherited_variables_to_drop(args: &[&str]) -> Vec<String> {
    let names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    server_variables_to_drop(names.iter().map(String::as_str), args)
}

/// [`variables_to_drop`], but the login token of the live eval tier stays for the session of an eval home, and for no other.
fn server_variables_to_drop<'a>(
    names: impl IntoIterator<Item = &'a str>,
    args: &[&str],
) -> Vec<String> {
    let eval = args
        .iter()
        .any(|arg| arg.starts_with(headwork_core::sandbox::EVAL_SESSION_PREFIX));
    let mut dropped = variables_to_drop(names);
    dropped.retain(|name| !(eval && name == crate::runtime::ENV_EVAL_TOKEN));
    dropped
}

/// The one session that holds the desk and every console as tabs when `zellij_sessions = "project"`.
const CONTROL_SESSION: &str = "headwork-control";

/// The one session that holds every project's tasks, the desk and the consoles when `zellij_sessions = "one"`. It is
/// shared under every setting: no bare close ends it.
pub const ALL_SESSION: &str = "headwork-all";

/// The payload's `source`. The plugin draws a running `server` with a steady `▸` on the tab row, so a waiting session
/// does not look like a working one there.
const fn sidebar_source(status: &SidebarStatus) -> &'static str {
    match status {
        SidebarStatus::Waiting(_) => "server",
        SidebarStatus::Running
        | SidebarStatus::Pending
        | SidebarStatus::Done
        | SidebarStatus::Idle => "claude",
    }
}

fn cut_text(text: &str) -> &str {
    cut_to(text, SIDEBAR_TEXT)
}

fn cut_to(text: &str, most: usize) -> &str {
    text.char_indices()
        .nth(most)
        .and_then(|(end, _)| text.get(..end))
        .unwrap_or(text)
}

/// A Zellij session name made of what Zellij and a file name both take: letters, digits, `-` and `_`; anything else
/// becomes `-`.
#[must_use]
pub fn session_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() {
        "headwork".to_owned()
    } else {
        name
    }
}

/// `zellij list-sessions -n` parsed: the live sessions and the exited ones Zellij would resurrect with their old panes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionList {
    /// The names of the live sessions.
    pub live: Vec<String>,
    /// The names of the exited, resurrectable sessions.
    pub exited: Vec<String>,
}

impl SessionList {
    /// Whether `name` is a live session.
    #[must_use]
    pub fn is_live(&self, name: &str) -> bool {
        self.live.iter().any(|live| live == name)
    }

    /// Whether `name` is an exited session Zellij would resurrect.
    #[must_use]
    pub fn is_exited(&self, name: &str) -> bool {
        self.exited.iter().any(|exited| exited == name)
    }
}

/// Parses `zellij list-sessions -n` into the live and the exited sessions.
#[must_use]
pub fn parse_session_list(text: &str) -> SessionList {
    let mut list = SessionList::default();
    for line in text.lines() {
        let Some(name) = line.split_whitespace().next() else {
            continue;
        };
        if line.contains("EXITED") {
            list.exited.push(name.to_owned());
        } else {
            list.live.push(name.to_owned());
        }
    }
    list
}

/// Parses `zellij list-sessions -n`: the names of the exited sessions Zellij would resurrect with their old panes.
#[must_use]
pub fn parse_exited_sessions(text: &str) -> Vec<String> {
    parse_session_list(text).exited
}

/// The Zellij program, found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    program: PathBuf,
}

impl Cli {
    /// Finds the Zellij program: `program` when given, else `zellij` on `PATH`, else the install folder of the OS
    /// (`%LOCALAPPDATA%/Zellij` on Windows, Homebrew's folders on macOS), else plain `zellij`.
    #[must_use]
    pub fn locate(program: Option<&Path>) -> Self {
        let program = program
            .map(Path::to_path_buf)
            .or_else(on_path)
            .or_else(installed)
            .unwrap_or_else(|| PathBuf::from("zellij"));
        Self { program }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.args(args).env(MSYS2_ARG_CONV_VAR, "*");
        for var in OWN_VARS {
            command.env_remove(var);
        }
        command
    }

    /// A Zellij call that may start the session's server, which every pane then inherits from: its environment must not
    /// carry [`MSYS2_ARG_CONV_VAR`]. Its arguments hold no paths, so they need no protection from conversion.
    fn server_command(&self, args: &[&str]) -> Command {
        let mut command = self.command(args);
        command.env_remove(MSYS2_ARG_CONV_VAR);
        for (name, value) in terminal_defaults(set_in_environment) {
            command.env(name, value);
        }
        command
    }

    fn attach_command(&self, args: &[&str], cwd: &Path) -> Command {
        let mut command = self.server_command(args);
        command.current_dir(cwd);
        for name in inherited_variables_to_drop(args) {
            command.env_remove(name);
        }
        command
    }

    fn run_bounded(
        &self,
        mut command: Command,
        args: &[&str],
        deadline: Duration,
    ) -> Result<(), HostError> {
        match timed::run(&mut command, deadline) {
            Ok(ran) if ran.success() => Ok(()),
            Ok(ran) => Err(HostError::Failed {
                command: args.join(" "),
                message: ran.printed(),
            }),
            Err(TimedError::TimedOut { .. }) => Ok(()),
            Err(TimedError::Start { source, .. }) => Err(HostError::Run {
                program: self.program.display().to_string(),
                source,
            }),
        }
    }

    fn run_timed(&self, mut command: Command, args: &[&str]) -> Result<String, HostError> {
        let ran = timed::run(&mut command, ZELLIJ_TIMEOUT).map_err(|error| match error {
            TimedError::Start { source, .. } => HostError::Run {
                program: self.program.display().to_string(),
                source,
            },
            TimedError::TimedOut { .. } => HostError::TimedOut {
                command: args.join(" "),
                message: error.to_string(),
            },
        })?;
        if ran.success() {
            Ok(ran.stdout)
        } else {
            Err(HostError::Failed {
                command: args.join(" "),
                message: ran.printed(),
            })
        }
    }
}

/// Refuses, under a test runner, a command that closes or takes over a Zellij session not named `hw-test-*` (see
/// [`headwork_core::test_guard::zellij_target`]).
#[track_caller]
fn guard(args: &[&str]) -> Result<(), HostError> {
    let Some(target) = headwork_core::test_guard::zellij_target(args) else {
        return Ok(());
    };
    if headwork_core::test_guard::zellij_allowed(&target) {
        return Ok(());
    }
    let command = args.join(" ");
    crate::test_guard::host_refusal(
        "zellij",
        &command,
        "under test only a session named `hw-test-*` may be closed, killed or attached",
        std::panic::Location::caller(),
    )
    .map_or(Ok(()), |message| {
        Err(HostError::Failed { command, message })
    })
}

/// Runs `run` after the guard, and writes the host-close log lines around it when the command closes something.
#[track_caller]
fn logged<T>(args: &[&str], run: impl FnOnce() -> Result<T, HostError>) -> Result<T, HostError> {
    let caller = std::panic::Location::caller();
    let refused = guard(args);
    let closing = headwork_core::test_guard::zellij_closes(args).then(|| {
        crate::host_close_log::Closing::begin(
            "zellij",
            &args.join(" "),
            caller,
            refused.as_ref().err().map(ToString::to_string).as_deref(),
        )
    });
    let result = refused.and_then(|()| run());
    if let Some(closing) = closing {
        closing.finish(&result);
    }
    result
}

fn on_path() -> Option<PathBuf> {
    let name = format!("zellij{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
}

fn installed() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        places.push(PathBuf::from(local).join("Zellij/zellij.exe"));
    }
    places.push(PathBuf::from("/opt/homebrew/bin/zellij"));
    places.push(PathBuf::from("/usr/local/bin/zellij"));
    places.into_iter().find(|place| place.is_file())
}

impl Cli {
    fn pty_client(&self, session: &str) -> Result<PtyClient, HostError> {
        self.pty_running(&["attach", session], None)
    }

    /// The pty client of [`Cli::pty_client`] running `args`; with `cwd`, the call that may start the server, in that
    /// folder and with the environment a server gets.
    fn pty_running(&self, args: &[&str], cwd: Option<&Path>) -> Result<PtyClient, HostError> {
        guard(args)?;
        let failed = |message: String| HostError::Failed {
            command: format!("{} (pty client)", args.join(" ")),
            message,
        };
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize {
                rows: TOUCH_ROWS,
                cols: TOUCH_COLUMNS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| failed(error.to_string()))?;
        let mut command = portable_pty::CommandBuilder::new(&self.program);
        command.args(args);
        if let Some(cwd) = cwd {
            command.cwd(cwd);
            for (name, value) in terminal_defaults(set_in_environment) {
                command.env(name, value);
            }
        }
        for name in inherited_variables_to_drop(args) {
            command.env_remove(name);
        }
        for name in OWN_VARS {
            command.env_remove(name);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| HostError::Run {
                program: self.program.display().to_string(),
                source: std::io::Error::other(error.to_string()),
            })?;
        drop(pair.slave);
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| failed(error.to_string()))?;
        let writer: PtyWriter = std::sync::Arc::new(std::sync::Mutex::new(
            pair.master
                .take_writer()
                .map_err(|error| failed(error.to_string()))?,
        ));
        let answerer = std::sync::Arc::clone(&writer);
        std::thread::spawn(move || {
            let mut sink = [0_u8; 4096];
            let mut queries = CursorQueries::default();
            while let Ok(read) = reader.read(&mut sink) {
                let Some(chunk) = sink.get(..read).filter(|chunk| !chunk.is_empty()) else {
                    break;
                };
                for _ in 0..queries.feed(chunk) {
                    if let Ok(mut answer) = answerer.lock() {
                        drop(
                            answer
                                .write_all(CURSOR_ANSWER)
                                .and_then(|()| answer.flush()),
                        );
                    }
                }
            }
        });
        Ok(PtyClient {
            child,
            writer,
            _master: pair.master,
        })
    }
}

impl Runner for Cli {
    fn program_name(&self) -> String {
        if on_path().is_some_and(|found| found == self.program) {
            return "zellij".to_owned();
        }
        let shown = self.program.display().to_string();
        if shown.contains(' ') {
            format!("& \"{shown}\"")
        } else {
            shown
        }
    }

    fn would_hide_sessions(&self) -> bool {
        crate::elevation::this_process_hides_sessions()
    }

    fn cached_session_name(&self, id: &str) -> Option<String> {
        let local = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty())?;
        let file = PathBuf::from(local)
            .join("Zellij/cache/contract_version_1/session_info")
            .join(id)
            .join("session-metadata.kdl");
        parse_metadata_name(&std::fs::read_to_string(file).ok()?)
    }

    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        logged(args, || {
            let mut command = self.command(args);
            if let Some(pane) = pane {
                command.env(PANE_VAR, pane);
            }
            self.run_timed(command, args)
        })
    }

    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError> {
        let args = ["attach", "-b", session];
        guard(&args)?;
        let mut command = self.attach_command(&args, cwd);
        leave_the_job(&mut command);
        match self.run_timed(command, &args) {
            Err(HostError::Run { .. }) if cfg!(windows) => self
                .run_timed(self.attach_command(&args, cwd), &args)
                .map(drop),
            other => other.map(drop),
        }
    }

    fn attach_foreground(&self, session: &str) -> Result<(), HostError> {
        let args = ["attach", session];
        guard(&args)?;
        let mut command = self.server_command(&args);
        for name in inherited_variables_to_drop(&args) {
            command.env_remove(name);
        }
        let status = command.status().map_err(|source| HostError::Run {
            program: self.program.display().to_string(),
            source,
        })?;
        if status.success() {
            Ok(())
        } else {
            Err(HostError::Failed {
                command: args.join(" "),
                message: format!("exited with {status}"),
            })
        }
    }

    #[cfg(windows)]
    fn hidden_client(&self, session: &str) -> Result<Client, HostError> {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        guard(&["attach", session])?;
        let start = |flags: u32| {
            let mut command = self.server_command(&["attach", session]);
            command
                .creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command.spawn()
        };
        let child = start(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| start(CREATE_NO_WINDOW))
            .map_err(|source| HostError::Run {
                program: self.program.display().to_string(),
                source,
            })?;
        Ok(Client {
            child: Some(child),
            _pty: None,
            on_end: None,
        })
    }

    #[cfg(not(windows))]
    fn hidden_client(&self, session: &str) -> Result<Client, HostError> {
        Ok(Client {
            child: None,
            _pty: Some(self.pty_client(session)?),
            on_end: None,
        })
    }

    #[cfg(windows)]
    fn attach_with_layout(
        &self,
        session: &str,
        cwd: &Path,
        layout: &Path,
    ) -> Result<Client, HostError> {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let layout = layout.display().to_string();
        let args = [
            "attach",
            "-c",
            session,
            "options",
            "--default-layout",
            &layout,
        ];
        guard(&args)?;
        let start = |flags: u32| {
            let mut command = self.attach_command(&args, cwd);
            command
                .creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command.spawn()
        };
        let child = start(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| start(CREATE_NO_WINDOW))
            .map_err(|source| HostError::Run {
                program: self.program.display().to_string(),
                source,
            })?;
        Ok(Client {
            child: Some(child),
            _pty: None,
            on_end: None,
        })
    }

    #[cfg(not(windows))]
    fn attach_with_layout(
        &self,
        session: &str,
        cwd: &Path,
        layout: &Path,
    ) -> Result<Client, HostError> {
        let layout = layout.display().to_string();
        let args = [
            "attach",
            "-c",
            session,
            "options",
            "--default-layout",
            &layout,
        ];
        Ok(Client {
            child: None,
            _pty: Some(self.pty_running(&args, Some(cwd))?),
            on_end: None,
        })
    }

    fn send(&self, args: &[&str], deadline: Duration) -> Result<(), HostError> {
        logged(args, || {
            self.run_bounded(self.command(args), args, deadline)
        })
    }

    fn touch_client(&self, session: &str, wait: Duration) -> Result<(), HostError> {
        guard(&["attach", session])?;
        let count = || {
            self.run(None, &["-s", session, "action", "list-clients"])
                .map_or(0, |text| parse_clients(&text).len())
        };
        let before = count();
        let attached = || count() > before;
        let failed = |message: String| HostError::Failed {
            command: format!("attach {session} (touch)"),
            message,
        };
        let client = self.pty_client(session)?;
        let writer = std::sync::Arc::clone(&client.writer);
        let step = Duration::from_millis(100);
        let mut waited = Duration::ZERO;
        let mut seen = attached();
        while !seen && waited < wait {
            std::thread::sleep(step);
            waited += step;
            seen = attached();
        }
        let pressed = if seen {
            let press = |bytes: &[u8]| {
                let mut input = writer
                    .lock()
                    .map_err(|_| failed("the touch client's input is poisoned".to_owned()))?;
                input
                    .write_all(bytes)
                    .and_then(|()| input.flush())
                    .map_err(|error| failed(error.to_string()))
            };
            press(b"\r")
        } else {
            Err(HostError::Missing(format!(
                "the touch client of session `{session}` did not attach within {} ms",
                wait.as_millis()
            )))
        };
        std::thread::sleep(Duration::from_millis(300));
        drop(client);
        pressed
    }
}

#[cfg(windows)]
fn leave_the_job(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
}

#[cfg(not(windows))]
const fn leave_the_job(_command: &mut Command) {}

/// One pane of `zellij action list-panes --json --all`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListedPane {
    id: u32,
    #[serde(default)]
    is_plugin: bool,
    #[serde(default)]
    is_floating: bool,
    #[serde(default)]
    exited: bool,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pane_x: i32,
    #[serde(default)]
    pane_y: i32,
    #[serde(default)]
    pane_rows: i32,
    #[serde(default)]
    pane_columns: i32,
    #[serde(default)]
    pane_content_x: Option<i32>,
    #[serde(default)]
    pane_content_y: Option<i32>,
    #[serde(default)]
    pane_content_columns: Option<i32>,
    #[serde(default)]
    cursor_coordinates_in_pane: Option<(i32, i32)>,
    #[serde(default)]
    terminal_command: Option<String>,
    #[serde(default)]
    pane_command: Option<String>,
    #[serde(default)]
    pane_cwd: Option<String>,
    #[serde(default)]
    attention: Option<RawAttention>,
    #[serde(default)]
    tab_id: Option<u32>,
    #[serde(default)]
    plugin_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawAttention {
    #[serde(default)]
    status: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    detail: Value,
}

impl ListedPane {
    /// Whether this is the sidebar plugin's pane, told by its title or its plugin's URL.
    fn is_sidebar(&self) -> bool {
        let name = SIDEBAR_PLUGIN_FILE.trim_end_matches(".wasm");
        self.is_plugin
            && (self.title.contains(name)
                || self
                    .plugin_url
                    .as_deref()
                    .is_some_and(|url| url.contains(name)))
    }

    const fn is_floating_plugin(&self) -> bool {
        self.is_plugin && self.is_floating
    }

    const fn is_terminal(&self) -> bool {
        !self.is_plugin
    }

    fn in_tab(&self, tab: Option<u32>) -> bool {
        tab.is_none() || self.tab_id == tab
    }

    /// Whether it may run `argv`: its command line holds every argument, or is not known. The program is left out, since
    /// Zellij may show it under its full path.
    fn runs(&self, argv: &[String]) -> bool {
        self.terminal_command.as_deref().is_none_or(|command| {
            argv.iter()
                .skip(1)
                .all(|argument| command.contains(argument.as_str()))
        })
    }

    const fn is_program(&self) -> bool {
        self.terminal_command.is_some()
    }

    fn command(&self) -> String {
        self.terminal_command
            .clone()
            .or_else(|| self.pane_command.clone())
            .unwrap_or_default()
    }

    fn state(&self) -> &'static str {
        let status = self
            .attention
            .as_ref()
            .map(|attention| {
                attention
                    .status
                    .to_ascii_lowercase()
                    .replace([' ', '_'], "")
            })
            .unwrap_or_default();
        match status.as_str() {
            "needsyou" => "blocked",
            "working" => "working",
            _ => "idle",
        }
    }

    fn blocked_reason(&self) -> Option<String> {
        let attention = self.attention.as_ref()?;
        let text = attention.text.trim();
        if !text.is_empty() {
            return Some(text.to_owned());
        }
        let detail = |key: &str| {
            attention
                .detail
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        detail("body")
            .or_else(|| detail("title"))
            .or_else(|| detail("kind"))
    }

    fn columns(&self) -> Option<usize> {
        self.pane_content_columns
            .and_then(|columns| usize::try_from(columns).ok())
            .filter(|columns| *columns > 0)
    }

    fn cursor_cell(&self) -> Option<(usize, usize)> {
        let (x, y) = self.cursor_coordinates_in_pane?;
        let column = x - (self.pane_content_x? - self.pane_x);
        let row = y - (self.pane_content_y? - self.pane_y);
        Some((usize::try_from(column).ok()?, usize::try_from(row).ok()?))
    }

    fn session_id(&self) -> Option<String> {
        let command = self.terminal_command.as_deref()?;
        let mut words = command.split_whitespace();
        words
            .by_ref()
            .find(|word| matches!(*word, "--session-id" | "--resume"))?;
        words.next().map(|word| word.trim_matches('"').to_owned())
    }
}

/// Parses `zellij action list-panes --json --all`: every pane of a session, plugin panes included.
///
/// # Errors
///
/// Returns the parser's error.
pub fn parse_panes(text: &str) -> Result<Vec<ListedPane>, serde_json::Error> {
    serde_json::from_str(text)
}

/// Whether `zellij action list-panes --json --all` of a session lists the sidebar plugin's pane.
///
/// # Errors
///
/// Returns the parser's error.
pub fn has_sidebar_pane(text: &str) -> Result<bool, serde_json::Error> {
    Ok(parse_panes(text)?.iter().any(ListedPane::is_sidebar))
}

/// Cuts the lines of `zellij action dump-screen` into the pane's rows, `columns` cells each.
///
/// Zellij prints a soft-wrapped line as one line, and Claude Code's screen fills its rows to the last column, so a rule,
/// the input line and the status line come out glued together. Widths are those of the terminal: two cells for a wide
/// character, none for a combining one.
#[must_use]
pub fn screen_rows(text: &str, columns: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut row = String::new();
        let mut used = 0;
        for c in line.chars() {
            let width = c.width().unwrap_or(0);
            if used + width > columns && used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(c);
            used += width;
        }
        rows.push(row);
    }
    rows
}

/// The screen `read_screen` makes of a pane's viewport `dump`.
///
/// `columns` is the pane's width in cells and `cursor` its cursor (cell, row). The screen is the last `lines` rows
/// without trailing blank ones, with the cursor when it falls inside them.
#[must_use]
pub fn viewport_screen(
    dump: &str,
    columns: Option<usize>,
    cursor: Option<(usize, usize)>,
    lines: u32,
) -> Screen {
    let mut rows: Vec<String> = columns.map_or_else(
        || dump.lines().map(str::to_owned).collect(),
        |columns| screen_rows(dump, columns),
    );
    for row in &mut rows {
        row.truncate(row.trim_end().len());
    }
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    let wanted = usize::try_from(lines).unwrap_or(usize::MAX);
    let skip = rows.len().saturating_sub(wanted);
    let kept = rows.get(skip..).unwrap_or_default();
    let cursor = cursor.and_then(|(cell, row)| {
        let line = row.checked_sub(skip)?;
        let text = kept.get(line)?;
        let mut used = 0;
        let column = text
            .chars()
            .take_while(|c| {
                used += c.width().unwrap_or(0);
                used <= cell
            })
            .count();
        Some(Cursor { line, column })
    });
    Screen {
        text: kept.join("\n"),
        cursor,
    }
}

/// Parses `zellij list-sessions -n`: the names of the live sessions; exited, resurrectable ones are left out.
#[must_use]
pub fn parse_sessions(text: &str) -> Vec<String> {
    parse_session_list(text).live
}

/// The cursor position query (DSR 6) a terminal must answer. The Windows pseudo console sends it once at start and
/// holds the client's output until the answer comes, so a touch client that never answers never attaches.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";

/// The answer to [`CURSOR_QUERY`]: the cursor at the top left corner.
const CURSOR_ANSWER: &[u8] = b"\x1b[1;1R";

/// Counts the cursor position queries in a pty's output read in chunks, a query split across two chunks included.
#[derive(Debug, Default)]
pub struct CursorQueries {
    carry: Vec<u8>,
}

impl CursorQueries {
    /// The number of queries that end in `chunk`.
    pub fn feed(&mut self, chunk: &[u8]) -> usize {
        self.carry.extend_from_slice(chunk);
        let found = self
            .carry
            .windows(CURSOR_QUERY.len())
            .filter(|window| *window == CURSOR_QUERY)
            .count();
        let keep = if self.carry.ends_with(CURSOR_QUERY) {
            0
        } else {
            (1..CURSOR_QUERY.len())
                .rev()
                .find(|&tail| {
                    self.carry
                        .ends_with(CURSOR_QUERY.get(..tail).unwrap_or_default())
                })
                .unwrap_or(0)
        };
        let start = self.carry.len() - keep;
        self.carry.drain(..start);
        found
    }
}

/// Parses `zellij action list-clients`: the ids of the attached clients; the header, blank lines and any other text read as none.
#[must_use]
pub fn parse_clients(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter_map(|token| token.parse().ok())
        .collect()
}

#[derive(Debug, Clone)]
struct Block {
    surfaces: Vec<u32>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Block {
    const fn right(&self) -> i32 {
        self.x + self.width
    }

    const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    const fn same_rectangle(&self, other: &Self) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.width == other.width
            && self.height == other.height
    }

    fn absorb(&mut self, other: Self) {
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        self.surfaces.extend(other.surfaces);
        self.x = self.x.min(other.x);
        self.y = self.y.min(other.y);
        self.width = right - self.x;
        self.height = bottom - self.y;
    }
}

fn blocks(panes: &[ListedPane]) -> Vec<Block> {
    let mut sorted: Vec<&ListedPane> = panes
        .iter()
        .filter(|pane| pane.is_terminal() && !pane.is_floating)
        .collect();
    sorted.sort_by_key(|pane| (pane.pane_y, pane.pane_x, pane.id));
    let mut blocks: Vec<Block> = Vec::new();
    for pane in sorted {
        let block = Block {
            surfaces: vec![pane.id],
            x: pane.pane_x,
            y: pane.pane_y,
            width: pane.pane_columns,
            height: pane.pane_rows,
        };
        match blocks.iter_mut().find(|held| held.same_rectangle(&block)) {
            Some(held) => held.surfaces.push(pane.id),
            None => blocks.push(block),
        }
    }
    merge_stacks(blocks)
}

fn merge_stacks(mut blocks: Vec<Block>) -> Vec<Block> {
    blocks.sort_by_key(|block| (block.x, block.width, block.y));
    let mut merged: Vec<Block> = Vec::new();
    let mut column: Vec<Block> = Vec::new();
    let mut collapsed: Vec<Block> = Vec::new();
    for block in blocks {
        if let Some(first) = column.first()
            && (first.x != block.x || first.width != block.width)
        {
            flush_column(&mut merged, &mut column, &mut collapsed);
        }
        if block.height == 1 && collapsed.last().is_none_or(|last| last.bottom() == block.y) {
            collapsed.push(block);
            continue;
        }
        let mut big = block;
        let below_is_big = collapsed.last().is_some_and(|last| last.bottom() == big.y);
        let above_is_stack = column.last().is_some_and(|last| {
            last.surfaces.len() > 1 && last.bottom() == collapsed.first().map_or(big.y, |c| c.y)
        });
        if below_is_big && !above_is_stack {
            for part in std::mem::take(&mut collapsed).into_iter().rev() {
                let mut stack = part;
                stack.absorb(big);
                big = stack;
            }
        } else {
            attach_above(&mut column, &mut collapsed);
        }
        column.push(big);
    }
    flush_column(&mut merged, &mut column, &mut collapsed);
    merged.sort_by_key(|block| (block.y, block.x));
    merged
}

fn attach_above(column: &mut Vec<Block>, collapsed: &mut Vec<Block>) {
    let Some(first) = collapsed.first() else {
        return;
    };
    match column.last_mut() {
        Some(previous) if previous.bottom() == first.y => {
            for part in collapsed.drain(..) {
                previous.absorb(part);
            }
        }
        _ => column.append(collapsed),
    }
}

fn flush_column(merged: &mut Vec<Block>, column: &mut Vec<Block>, collapsed: &mut Vec<Block>) {
    if column.is_empty() && collapsed.len() > 1 {
        let mut parts = collapsed.drain(..);
        if let Some(mut stack) = parts.next() {
            for part in parts {
                stack.absorb(part);
            }
            column.push(stack);
        }
    } else {
        attach_above(column, collapsed);
    }
    merged.append(column);
}

/// The split layout of a session's tiled terminal panes, from their geometry.
///
/// Panes in one rectangle (Zellij suppresses all but one) and a column of one-row panes beside the expanded one (a
/// stack) form one leaf with several surfaces. The panes are cut apart by a full-height line (side by side) or a
/// full-width line (down), recursively. When no line separates them, they sit side by side in equal parts. `None` when
/// the session has no such pane.
#[must_use]
pub fn pane_tree(session: &str, panes: &[ListedPane]) -> Option<PaneTree> {
    let blocks = blocks(panes);
    if blocks.is_empty() {
        None
    } else {
        Some(build(session, blocks))
    }
}

fn leaf(session: &str, block: &Block) -> PaneTree {
    let surfaces: Vec<SurfaceId> = block
        .surfaces
        .iter()
        .map(|number| SurfaceId(surface_id(session, *number)))
        .collect();
    let first = block.surfaces.first().copied().unwrap_or_default();
    PaneTree::Leaf {
        pane: PaneId(surface_id(session, first)),
        surfaces,
    }
}

fn build(session: &str, blocks: Vec<Block>) -> PaneTree {
    if let [only] = blocks.as_slice() {
        return leaf(session, only);
    }
    for side_by_side in [true, false] {
        if let Some((ratio, groups)) = cut(&blocks, side_by_side) {
            return PaneTree::Split {
                down: !side_by_side,
                ratio,
                parts: groups
                    .into_iter()
                    .map(|group| build(session, group))
                    .collect(),
            };
        }
    }
    let mut ordered = blocks;
    ordered.sort_by_key(|block| (block.x, block.y));
    PaneTree::Split {
        down: false,
        ratio: 0.5,
        parts: ordered.iter().map(|block| leaf(session, block)).collect(),
    }
}

const fn span(block: &Block, side_by_side: bool) -> (i32, i32) {
    if side_by_side {
        (block.x, block.right())
    } else {
        (block.y, block.bottom())
    }
}

fn cut(blocks: &[Block], side_by_side: bool) -> Option<(f64, Vec<Vec<Block>>)> {
    let low = blocks.iter().map(|b| span(b, side_by_side).0).min()?;
    let high = blocks.iter().map(|b| span(b, side_by_side).1).max()?;
    let lines: BTreeSet<i32> = blocks
        .iter()
        .map(|b| span(b, side_by_side).1)
        .filter(|&end| end < high)
        .filter(|&line| {
            blocks.iter().all(|b| {
                let (start, end) = span(b, side_by_side);
                end <= line || start >= line
            })
        })
        .collect();
    let first = *lines.first()?;
    let mut groups: Vec<Vec<Block>> = vec![Vec::new(); lines.len() + 1];
    for block in blocks {
        let start = span(block, side_by_side).0;
        let slot = lines.iter().filter(|&&line| line <= start).count();
        if let Some(group) = groups.get_mut(slot) {
            group.push(block.clone());
        }
    }
    let total = high - low;
    let ratio = if total > 0 {
        f64::from(first - low) / f64::from(total)
    } else {
        0.5
    };
    Some((ratio, groups))
}

fn now_ms() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
}

fn is_gone(error: &HostError) -> bool {
    match error {
        HostError::Failed { message, .. } => {
            let message = message.to_ascii_lowercase();
            message.contains("not found") || message.contains("no session named")
        }
        HostError::Run { .. }
        | HostError::TimedOut { .. }
        | HostError::Parse { .. }
        | HostError::NotRunning
        | HostError::Missing(_)
        | HostError::Unreachable { .. }
        | HostError::Unreadable { .. }
        | HostError::Elevated { .. } => false,
    }
}

fn is_no_client(error: &HostError) -> bool {
    matches!(error, HostError::Failed { message, .. } if message.contains(NO_CLIENT))
}

/// The failure of a listing of the panes of `session` as [`HostError::Unreadable`], so that it counts as unknown. A
/// session that is gone, refused or behind a host that does not run keeps its own error.
fn unreadable(session: &str, error: HostError) -> HostError {
    if is_gone(&error)
        || error.is_unknown()
        || matches!(error, HostError::NotRunning | HostError::Elevated { .. })
    {
        return error;
    }
    HostError::Unreadable {
        session: session.to_owned(),
        reason: error.to_string(),
        timed_out: error.is_timeout(),
    }
}

/// `None` for a session that is gone, cannot be reached or cannot be read, which a listing over all sessions leaves out.
fn unless_absent<T>(result: Result<T, HostError>) -> Result<Option<T>, HostError> {
    match result {
        Err(error) if error.is_unknown() => Ok(None),
        other => unless_gone(other),
    }
}

fn unless_gone<T>(result: Result<T, HostError>) -> Result<Option<T>, HostError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn tolerate_gone(result: Result<(), HostError>) -> Result<(), HostError> {
    match result {
        Err(error) if is_gone(&error) => Ok(()),
        other => other,
    }
}

fn tolerate_no_client(result: Result<(), HostError>) -> Result<(), HostError> {
    match result {
        Err(error) if is_no_client(&error) => Ok(()),
        other => tolerate_gone(other),
    }
}

fn ctrl_key_letter(c: char) -> Option<char> {
    c.is_ascii_alphabetic().then(|| c.to_ascii_lowercase())
}

/// The answer of a session that is no longer listed after it printed nothing usable.
fn ended_meanwhile(args: &[&str], session: &str) -> HostError {
    HostError::Failed {
        command: args.join(" "),
        message: format!("session `{session}` not found: it ended while it was asked"),
    }
}

fn titled(tabs: &[ListedTab], title: &str) -> Option<u32> {
    tabs.iter()
        .find(|tab| tab_title(&tab.name) == title)
        .map(|tab| tab.tab_id)
}

fn pane_number(printed: &str) -> Option<u32> {
    printed.trim().strip_prefix("terminal_")?.parse().ok()
}

fn parse_pane_id(id: &str) -> Result<(&str, u32), HostError> {
    id.rsplit_once(':')
        .and_then(|(session, number)| Some((session, number.parse().ok()?)))
        .ok_or_else(|| {
            HostError::Missing(format!("`{id}` is not a Zellij pane id (`<session>:<n>`)"))
        })
}

fn pane_numbered<'a>(
    panes: impl IntoIterator<Item = &'a ListedPane>,
    number: u32,
) -> Option<&'a ListedPane> {
    panes.into_iter().find(|pane| pane.id == number)
}

fn surface_id(session: &str, number: u32) -> String {
    format!("{session}:{number}")
}

fn terminal_target(number: u32) -> String {
    format!("terminal_{number}")
}

fn terminal_only(mut listed: Vec<ListedPane>) -> Vec<ListedPane> {
    listed.retain(ListedPane::is_terminal);
    listed
}

/// A [`Runner`] kept to one session.
///
/// A command that names another session, or none it could be held to, is refused before it runs
/// ([`headwork_core::test_guard::zellij_stays_in`]), and the only listing it lets through is the session list.
///
/// An eval home's host runs behind it, so a store that names a pane of the user's session reaches nothing there.
#[derive(Debug)]
pub struct OnlySession<R> {
    runner: R,
    session: String,
}

impl<R: Runner> OnlySession<R> {
    /// `runner` kept to `session`.
    pub const fn new(runner: R, session: String) -> Self {
        Self { runner, session }
    }

    fn check(&self, args: &[&str]) -> Result<(), HostError> {
        if headwork_core::test_guard::zellij_stays_in(args, &self.session) {
            return Ok(());
        }
        Err(HostError::Failed {
            command: args.join(" "),
            message: format!(
                "refused: this home's terminal host is kept to the session `{}`",
                self.session
            ),
        })
    }
}

impl<R: Runner> Runner for OnlySession<R> {
    fn run(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        self.check(args)?;
        self.runner.run(pane, args)
    }

    fn attach(&self, session: &str, cwd: &Path) -> Result<(), HostError> {
        self.check(&["attach", session])?;
        self.runner.attach(session, cwd)
    }

    fn attach_foreground(&self, session: &str) -> Result<(), HostError> {
        self.check(&["attach", session])?;
        self.runner.attach_foreground(session)
    }

    fn hidden_client(&self, session: &str) -> Result<Client, HostError> {
        self.check(&["attach", session])?;
        self.runner.hidden_client(session)
    }

    fn touch_client(&self, session: &str, wait: Duration) -> Result<(), HostError> {
        self.check(&["attach", session])?;
        self.runner.touch_client(session, wait)
    }

    fn attach_with_layout(
        &self,
        session: &str,
        cwd: &Path,
        layout: &Path,
    ) -> Result<Client, HostError> {
        self.check(&["attach", session])?;
        self.runner.attach_with_layout(session, cwd, layout)
    }

    fn send(&self, args: &[&str], deadline: Duration) -> Result<(), HostError> {
        self.check(args)?;
        self.runner.send(args, deadline)
    }

    fn would_hide_sessions(&self) -> bool {
        self.runner.would_hide_sessions()
    }

    fn program_name(&self) -> String {
        self.runner.program_name()
    }

    fn cached_session_name(&self, id: &str) -> Option<String> {
        self.runner.cached_session_name(id)
    }
}

/// Zellij behind a [`Runner`].
#[derive(Debug)]
pub struct Zellij<R> {
    runner: R,
    labels: PathBuf,
    shell: PathBuf,
    notes: std::sync::Mutex<Vec<String>>,
    resets: std::sync::Mutex<Vec<String>>,
    grouping: Grouping,
    own_session: Option<String>,
    sidebar: Option<Sidebar>,
    shared: BTreeSet<String>,
    client_wait: Duration,
    events: std::sync::Mutex<Vec<HostEvent>>,
    touched_at: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    touch_deferred: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    touch_wait: Duration,
    late_wait: Duration,
    clock: Box<dyn Clock>,
    pass: std::sync::Mutex<Option<PassSnapshot>>,
}

/// What one pass learned from the read-only listings: the session list and each session's panes, valid until a command
/// that changes panes or sessions runs, and the sessions that could not be read, kept until the pass ends or the session
/// is killed or deleted.
#[derive(Debug, Default)]
struct PassSnapshot {
    sessions: Option<SessionList>,
    panes: std::collections::HashMap<String, Vec<ListedPane>>,
    unread: std::collections::HashMap<String, Unread>,
}

/// Whether a Zellij command only asks, so it may be sent again after a late answer. Told by the command word alone: a program
/// that `run` starts, or a tab's title, may hold any other word.
fn only_asks(args: &[&str]) -> bool {
    matches!(
        args,
        ["--version" | "list-sessions", ..]
            | [
                "-s",
                _,
                "action",
                "list-panes" | "list-tabs" | "list-clients" | "dump-screen",
                ..
            ]
    )
}

/// Whether a Zellij command always prints JSON, so that no output is no answer.
fn prints_json(args: &[&str]) -> bool {
    matches!(args, ["-s", _, "action", "list-panes" | "list-tabs", ..])
}

/// Whether a Zellij command only reads: it leaves the pass snapshot as it is.
fn reads_only(args: &[&str]) -> bool {
    args.iter().any(|word| {
        matches!(
            *word,
            "--version"
                | "list-sessions"
                | "list-panes"
                | "list-clients"
                | "list-tabs"
                | "dump-screen"
                | "send-keys"
        )
    })
}

impl<R: Runner> Zellij<R> {
    /// A host that runs commands through `runner` and keeps the pane labels under `labels`, one file per pane
    /// (`<labels>/<session>/<n>.label`; `<HEADWORK_HOME>/host/zellij` in practice).
    pub fn new(runner: R, labels: PathBuf) -> Self {
        Self {
            runner,
            labels,
            shell: crate::shell::default_shell(),
            notes: std::sync::Mutex::new(Vec::new()),
            resets: std::sync::Mutex::new(Vec::new()),
            grouping: Grouping::PerTask,
            own_session: None,
            sidebar: None,
            shared: BTreeSet::new(),
            client_wait: CLIENT_WAIT,
            events: std::sync::Mutex::new(Vec::new()),
            touched_at: std::sync::Mutex::new(std::collections::HashMap::new()),
            touch_deferred: std::sync::Mutex::new(std::collections::HashMap::new()),
            touch_wait: TOUCH_WAIT,
            late_wait: LATE_WAIT,
            clock: Box::new(MachineClock(std::time::Instant::now())),
            pass: std::sync::Mutex::new(None),
        }
    }

    fn with_pass<T>(&self, apply: impl FnOnce(&mut PassSnapshot) -> T) -> Option<T> {
        let mut held = self.pass.lock().ok()?;
        held.as_mut().map(apply)
    }

    fn forget_snapshot(&self) {
        self.with_pass(|snapshot| {
            snapshot.sessions = None;
            snapshot.panes.clear();
        });
    }

    /// Runs a command. One that only asks is sent again while the answer is late, for at most [`LATE_WAIT`] in all.
    fn exec(&self, pane: Option<&str>, args: &[&str]) -> Result<String, HostError> {
        self.exec_until(pane, args, self.late_until())
    }

    /// When a question asked now is given up.
    fn late_until(&self) -> Duration {
        self.clock.now() + self.late_wait
    }

    /// Waits for `pause`, at most to `until`, and doubles it for the next time.
    fn pause(&self, pause: &mut Duration, until: Duration) {
        self.clock
            .sleep((*pause).min(until.saturating_sub(self.clock.now())));
        *pause = (*pause * 2).min(LATE_PAUSE_MOST);
    }

    /// [`Zellij::exec`] that sends no question again once it is `until`.
    fn exec_until(
        &self,
        pane: Option<&str>,
        args: &[&str],
        until: Duration,
    ) -> Result<String, HostError> {
        if !reads_only(args) {
            self.forget_snapshot();
        }
        if let ["kill-session" | "delete-session", .., session] = args {
            self.with_pass(|snapshot| snapshot.unread.remove(*session));
        }
        let mut pause = LATE_PAUSE;
        loop {
            let answer = self
                .runner
                .run(pane, args)
                .map_err(late)
                .and_then(|text| self.not_blank(args, text));
            match answer {
                Err(error) if error.is_timeout() && only_asks(args) && self.clock.now() < until => {
                    self.pause(&mut pause, until);
                }
                other => return other.map_err(|error| self.access_denied(args, error)),
            }
        }
    }

    /// The answer `text` of a command. No output where JSON is expected is a late answer when the session is still listed,
    /// and says that the session is gone when it is not.
    fn not_blank(&self, args: &[&str], text: String) -> Result<String, HostError> {
        let ["-s", session, ..] = args else {
            return Ok(text);
        };
        if !prints_json(args) || !text.trim().is_empty() {
            return Ok(text);
        }
        if self
            .session_list_until(self.clock.now())
            .is_ok_and(|list| !list.is_live(session))
        {
            return Err(ended_meanwhile(args, session));
        }
        Err(HostError::TimedOut {
            command: args.join(" "),
            message: "it printed nothing".to_owned(),
        })
    }

    /// [`HostError::Unreachable`] for `session`, listed under the socket id `id` when that is known.
    fn unreachable(&self, session: &str, id: Option<String>) -> HostError {
        let listed = id.as_deref().unwrap_or(session);
        HostError::Unreachable {
            command: end_session_command(&self.runner.program_name(), listed),
            session: session.to_owned(),
            id,
        }
    }

    /// The failure of a command as [`HostError::Unreachable`] when Zellij denied the access to its session.
    fn access_denied(&self, args: &[&str], error: HostError) -> HostError {
        let (["-s", session, ..] | ["kill-session" | "delete-session", .., session]) = args else {
            return error;
        };
        if is_denial(&error) {
            return self.unreachable(
                session,
                is_session_id(session).then(|| (*session).to_owned()),
            );
        }
        error
    }

    /// The failure of a question about the one session `session` as [`HostError::Unreachable`] when Zellij answers that
    /// there is none of that name while an unreachable session listed under a socket id may be it. Without this a hidden
    /// session would pass for a closed one.
    fn named<T>(&self, session: &str, result: Result<T, HostError>) -> Result<T, HostError> {
        let Err(error) = result else {
            return result;
        };
        if !is_gone(&error) || is_session_id(session) {
            return Err(error);
        }
        let list = self.session_list()?;
        Err(self
            .hidden_under_id(&list, session, Match::ByName)
            .unwrap_or(error))
    }

    /// Whether listing the panes of the live session `listed` is refused. A session that is gone is not refused; any
    /// other failure says nothing either way and is returned.
    fn is_unreachable(&self, listed: &str) -> Result<bool, HostError> {
        match self.list_panes(listed) {
            Ok(_) => Ok(false),
            Err(error) if error.is_unreachable() => Ok(true),
            Err(error) if is_gone(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The sessions listed under a socket id that cannot be reached or read, with the name the cache gives each.
    fn silent_ids(&self, list: &SessionList) -> Vec<SilentId> {
        list.live
            .iter()
            .filter(|listed| is_session_id(listed))
            .filter_map(|id| {
                let unread = match self.is_unreachable(id) {
                    Ok(true) => None,
                    Err(HostError::Unreadable {
                        reason, timed_out, ..
                    }) => Some(Unread { reason, timed_out }),
                    Ok(false) | Err(_) => return None,
                };
                Some(SilentId {
                    id: id.clone(),
                    cached: self.runner.cached_session_name(id),
                    unread,
                })
            })
            .collect()
    }

    /// Why nothing is known about `name` when a session listed under a socket id may be it: [`HostError::Unreachable`]
    /// for a refused one, [`HostError::Unreadable`] for one that cannot be read. [`Match::ByName`] answers for opening a
    /// workspace: only a cached name equal to `name`, and nothing while `name` is live. [`Match::Possibly`] answers for
    /// calling something gone: a session of unknown name counts too, and so does one that shares its name with a live
    /// session.
    fn hidden_under_id(
        &self,
        list: &SessionList,
        name: &str,
        matching: Match,
    ) -> Option<HostError> {
        if matching == Match::ByName && list.is_live(name) {
            return None;
        }
        let mut ids = self.silent_ids(list);
        let found = ids
            .iter()
            .position(|silent| silent.cached.as_deref() == Some(name))
            .or_else(|| {
                (matching == Match::Possibly)
                    .then(|| ids.iter().position(|silent| silent.cached.is_none()))
                    .flatten()
            });
        found.map(|at| self.silent_error(name, ids.swap_remove(at)))
    }

    fn silent_error(&self, name: &str, silent: SilentId) -> HostError {
        match silent.unread {
            Some(unread) => unread.error(name),
            None => self.unreachable(name, Some(silent.id)),
        }
    }

    /// Refuses to create the session `name` while an unreachable or unreadable one of that name is listed under its socket
    /// id, and returns a note for each such one whose name is another or unknown.
    fn refuse_duplicate(&self, list: &SessionList, name: &str) -> Result<Vec<String>, HostError> {
        let mut notes = Vec::new();
        for silent in self.silent_ids(list) {
            if silent.cached.as_deref() == Some(name) {
                return Err(self.silent_error(name, silent));
            }
            let known = silent.cached.map_or_else(
                || "its name cannot be read".to_owned(),
                |other| format!("its name is `{other}`"),
            );
            let why = silent.unread.map_or_else(
                || "cannot be reached".to_owned(),
                |unread| format!("cannot be read: {}", unread.reason),
            );
            notes.push(format!(
                "a Zellij session listed as `{}` {why} ({known}); creating `{name}` all the same",
                silent.id
            ));
        }
        Ok(notes)
    }

    /// Refuses, changing nothing, to create the session `name`, and returns the notes a creation should record.
    fn may_create(&self, list: &SessionList, name: &str) -> Result<Vec<String>, HostError> {
        let notes = self.refuse_duplicate(list, name)?;
        if self.runner.would_hide_sessions() {
            return Err(HostError::Elevated {
                session: name.to_owned(),
            });
        }
        Ok(notes)
    }

    /// The same host waiting at most `touch_wait` for a touch ([`TOUCH_WAIT`] by default).
    #[must_use]
    pub fn with_touch_wait(self, touch_wait: Duration) -> Self {
        Self { touch_wait, ..self }
    }

    /// The same host asking a late question again for at most `late_wait` ([`LATE_WAIT`] by default).
    #[must_use]
    pub fn with_late_wait(self, late_wait: Duration) -> Self {
        Self { late_wait, ..self }
    }

    /// The same host waiting by `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Box<dyn Clock>) -> Self {
        Self { clock, ..self }
    }

    /// The same host waiting at most `client_wait` for its hidden client (`CLIENT_WAIT` by default).
    #[must_use]
    pub fn with_client_wait(self, client_wait: Duration) -> Self {
        Self {
            client_wait,
            ..self
        }
    }

    /// The same host keeping a project's workspaces as tabs of one session (`zellij_sessions = "project"`) when
    /// `per_project`, else one session per workspace.
    #[must_use]
    pub fn with_project_sessions(self, per_project: bool) -> Self {
        let grouping = if per_project {
            Grouping::PerProject
        } else {
            Grouping::PerTask
        };
        Self { grouping, ..self }
    }

    /// The same host keeping every workspace, the desk's and the consoles' too, as tabs of [`ALL_SESSION`]
    /// (`zellij_sessions = "one"`).
    #[must_use]
    pub fn with_one_session(self) -> Self {
        Self {
            grouping: Grouping::One,
            ..self
        }
    }

    /// The same host keeping every workspace as a tab of `session`, as [`Zellij::with_one_session`] does in
    /// [`ALL_SESSION`], and seeing no other session: the others are left out of every listing.
    #[must_use]
    pub fn with_own_session(self, session: String) -> Self {
        Self {
            grouping: Grouping::One,
            own_session: Some(session),
            ..self
        }
    }

    /// The one session that holds every workspace: its own ([`Zellij::with_own_session`]), else [`ALL_SESSION`].
    fn one_session(&self) -> &str {
        self.own_session.as_deref().unwrap_or(ALL_SESSION)
    }

    /// A tab of [`Zellij::one_session`] without the `<project>/` prefix its name carries.
    fn without_group<'a>(&self, session: &str, title: &'a str) -> &'a str {
        if session == self.one_session() {
            title.split_once('/').map_or(title, |(_, rest)| rest)
        } else {
            title
        }
    }

    /// The same host creating its sessions with `sidebar` and sending it states; `None` for neither.
    #[must_use]
    pub fn with_sidebar(self, sidebar: Option<Sidebar>) -> Self {
        Self { sidebar, ..self }
    }

    /// The shared session and the tab name of the workspace `title` of `group`; `None` when it has a session of its own.
    /// In the one session a tab is `<group>/<title>`, except for an item's session name, which stands alone.
    fn shared_tab(&self, group: &str, title: &str) -> Option<(String, String)> {
        match self.grouping {
            Grouping::PerTask => None,
            Grouping::PerProject => Some((session_name(group), title.to_owned())),
            Grouping::One if title != group && !is_item_session_name(title) => {
                Some((self.one_session().to_owned(), format!("{group}/{title}")))
            }
            Grouping::One => Some((self.one_session().to_owned(), title.to_owned())),
        }
    }

    /// Whether workspaces are tabs of shared sessions.
    fn tabbed(&self) -> bool {
        self.grouping != Grouping::PerTask
    }

    /// The same host knowing the projects whose sessions hold many tasks' tabs: with project sessions,
    /// [`TerminalHost::close_workspace`] never ends such a session, nor `headwork-control`.
    #[must_use]
    pub fn with_shared_sessions<I, S>(self, projects: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            shared: projects
                .into_iter()
                .map(|project| session_name(project.as_ref()))
                .collect(),
            ..self
        }
    }

    /// Whether a bare session holds more than one task's tabs: [`ALL_SESSION`] under every setting; with shared
    /// sessions, [`CONTROL_SESSION`], a configured project's session, or any session that lists more than one tab (so a
    /// project missing from the config, or a host built without [`Zellij::with_shared_sessions`], still keeps it) or
    /// answers late, so that its tabs are not known.
    fn is_shared(&self, session: &str) -> bool {
        session == self.one_session()
            || self.tabbed()
                && (session == CONTROL_SESSION
                    || self.shared.contains(session)
                    || self
                        .tabs_afresh(session)
                        .map_or_else(|error| error.is_timeout(), |tabs| tabs.len() > 1))
    }

    /// The same host opening `shell` in the panes [`TerminalHost::split`] makes.
    #[must_use]
    pub fn with_shell(self, shell: PathBuf) -> Self {
        Self { shell, ..self }
    }

    fn label_file(&self, session: &str, number: u32) -> PathBuf {
        self.labels.join(session).join(format!("{number}.label"))
    }

    fn write_label(&self, session: &str, number: u32, label: &str) -> Result<(), HostError> {
        let file = self.label_file(session, number);
        let write = |file: &Path| -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(file, label)
        };
        write(&file).map_err(|error| {
            HostError::Missing(format!(
                "writing the label file {}: {error}",
                file.display()
            ))
        })
    }

    fn read_label(&self, session: &str, number: u32) -> Option<String> {
        std::fs::read_to_string(self.label_file(session, number))
            .ok()
            .map(|label| label.trim().to_owned())
            .filter(|label| !label.is_empty())
    }

    fn drop_label(&self, session: &str, number: u32) {
        drop(std::fs::remove_file(self.label_file(session, number)));
    }

    fn prune_labels(&self, session: &str, listed: &[ListedPane]) {
        let Ok(entries) = std::fs::read_dir(self.labels.join(session)) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let number = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".label"))
                .and_then(|stem| stem.parse::<u32>().ok());
            if let Some(number) = number
                && !listed.iter().any(|pane| pane.id == number)
            {
                drop(std::fs::remove_file(path));
            }
        }
    }

    fn session_list(&self) -> Result<SessionList, HostError> {
        if let Some(Some(list)) = self.with_pass(|snapshot| snapshot.sessions.clone()) {
            return Ok(list);
        }
        self.session_list_afresh()
    }

    /// The session list asked of Zellij, never taken from the pass snapshot, which keeps the answer.
    fn session_list_afresh(&self) -> Result<SessionList, HostError> {
        self.session_list_until(self.late_until())
    }

    fn session_list_until(&self, until: Duration) -> Result<SessionList, HostError> {
        let mut list = match self.exec_until(None, &["list-sessions", "-n"], until) {
            Ok(text) => parse_session_list(&text),
            Err(HostError::Failed { message, .. }) if message.contains("No active") => {
                SessionList::default()
            }
            Err(error) => return Err(error),
        };
        if let Some(own) = &self.own_session {
            list.live.retain(|name| name == own);
            list.exited.retain(|name| name == own);
        }
        self.with_pass(|snapshot| snapshot.sessions = Some(list.clone()));
        Ok(list)
    }

    fn sessions(&self) -> Result<Vec<String>, HostError> {
        self.session_list().map(|list| list.live)
    }

    fn clients(&self, session: &str) -> Result<Vec<u32>, HostError> {
        self.run_in_session(session, None, &["action", "list-clients"])
            .map(|text| parse_clients(&text))
    }

    fn notify_session(&self, session: &str, text: &str) -> Result<bool, HostError> {
        let Some(clients) = unless_absent(self.clients(session))? else {
            return Ok(false);
        };
        if clients.is_empty() {
            return Ok(false);
        }
        let listed = match self.list_terminal_panes(session) {
            Err(error) if error.is_unreachable() => return Ok(false),
            other => unless_gone(other)?,
        };
        let Some(listed) = listed else {
            return Ok(false);
        };
        let Some(pane) = listed.first().map(|pane| pane.id) else {
            return Ok(false);
        };
        match self.prompt_notify(session, pane, text) {
            Ok(_) => Ok(true),
            Err(error) if is_no_client(&error) || is_gone(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Sends `kill-session` or `delete-session` for `session`; a session that is gone is not an error. The event
    /// [`EVENT_SESSION_CLOSED`] is recorded only when the command itself succeeded, so a session that was already gone
    /// is not logged as closed by headwork.
    #[track_caller]
    fn send_session_verb(&self, verb: &str, session: &str) -> Result<(), HostError> {
        let ran = self.exec(None, &[verb, session]).map(drop);
        if ran.is_ok() {
            self.record_event(EVENT_SESSION_CLOSED, format!("{session}: {verb}"));
        }
        tolerate_gone(ran)
    }

    /// Kills, then deletes, `session`.
    #[track_caller]
    fn end_session(&self, session: &str) -> Result<(), HostError> {
        self.send_session_verb("kill-session", session)?;
        self.send_session_verb("delete-session", session)
    }

    fn record_event(&self, kind: &'static str, text: String) {
        if let Ok(mut events) = self.events.lock() {
            events.push(HostEvent { kind, text });
        }
    }

    fn touched_recently(&self, session: &str) -> bool {
        let Ok(mut seen) = self.touched_at.lock() else {
            return false;
        };
        let now = std::time::Instant::now();
        if seen
            .get(session)
            .is_some_and(|last| now.duration_since(*last) < TOUCH_DEBOUNCE)
        {
            return true;
        }
        seen.insert(session.to_owned(), now);
        false
    }

    /// Gives `session` one Enter of client input (see [`TerminalHost::touch_untouched`]) once in its life: a session
    /// with the [`TOUCHED_MARKER`] is not touched again, and no session more than once a second in this process. Never
    /// fails: the outcome is an event.
    fn touch(&self, session: &str) -> bool {
        if self.touched_marker(session).is_file() || self.touched_recently(session) {
            return true;
        }
        self.forget_snapshot();
        match self.runner.touch_client(session, self.touch_wait) {
            Ok(()) => {
                let marked = std::fs::create_dir_all(self.labels.join(session))
                    .and_then(|()| std::fs::write(self.touched_marker(session), b""));
                if let Err(error) = marked {
                    self.record_event(EVENT_TOUCH_FAILED, format!("{session}: marker: {error}"));
                }
                self.record_event(EVENT_TOUCHED, session.to_owned());
                true
            }
            Err(error) => {
                self.record_event(EVENT_TOUCH_FAILED, format!("{session}: {error}"));
                false
            }
        }
    }

    fn touch_deferred_now(&self, session: &str) -> bool {
        let Ok(deferred) = self.touch_deferred.lock() else {
            return false;
        };
        deferred
            .get(session)
            .is_some_and(|since| since.elapsed() < TOUCH_RETRY)
    }

    fn defer_touch(&self, session: &str) {
        if let Ok(mut deferred) = self.touch_deferred.lock() {
            deferred.insert(session.to_owned(), std::time::Instant::now());
        }
    }

    fn touched_marker(&self, session: &str) -> PathBuf {
        self.labels.join(session).join(TOUCHED_MARKER)
    }

    fn sessions_to_touch(&self) -> Result<Vec<String>, HostError> {
        let live = self.session_list()?;
        let Ok(entries) = std::fs::read_dir(&self.labels) else {
            return Ok(Vec::new());
        };
        let mut found: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| live.is_live(name))
            .filter(|name| !self.touched_marker(name).is_file())
            .collect();
        found.sort();
        Ok(found)
    }

    fn record_note(&self, text: String) {
        if let Ok(mut notes) = self.notes.lock() {
            notes.push(text);
        }
    }

    fn list_panes(&self, session: &str) -> Result<Vec<ListedPane>, HostError> {
        if let Some(Some(listed)) = self.with_pass(|snapshot| snapshot.panes.get(session).cloned())
        {
            return Ok(listed);
        }
        self.unless_unread(session, || self.list_panes_afresh(session))
    }

    /// Asks a listing of `session` unless this pass already failed to read it; a failure marks it unread for the rest of
    /// the pass.
    fn unless_unread<T>(
        &self,
        session: &str,
        ask: impl FnOnce() -> Result<T, HostError>,
    ) -> Result<T, HostError> {
        if let Some(Some(unread)) = self.with_pass(|snapshot| snapshot.unread.get(session).cloned())
        {
            return Err(unread.error(session));
        }
        let answer = ask().map_err(|error| unreadable(session, error));
        if let Err(HostError::Unreadable {
            reason, timed_out, ..
        }) = &answer
        {
            let unread = Unread {
                reason: reason.clone(),
                timed_out: *timed_out,
            };
            self.with_pass(|snapshot| snapshot.unread.insert(session.to_owned(), unread));
        }
        answer
    }

    /// The panes of `session` asked of Zellij, never taken from the pass snapshot, which keeps the answer. A wait for a
    /// change lists through this: a listing the pass already holds cannot change.
    fn list_panes_afresh(&self, session: &str) -> Result<Vec<ListedPane>, HostError> {
        self.list_panes_until(session, self.late_until())
    }

    fn list_panes_until(
        &self,
        session: &str,
        until: Duration,
    ) -> Result<Vec<ListedPane>, HostError> {
        let args = ["-s", session, "action", "list-panes", "--json", "--all"];
        let text = self.exec_until(None, &args, until)?;
        let listed = parse_panes(&text).map_err(|source| {
            if self
                .session_list_afresh()
                .is_ok_and(|list| !list.is_live(session))
            {
                return ended_meanwhile(&args, session);
            }
            HostError::Parse {
                command: args.join(" "),
                source,
            }
        })?;
        self.with_pass(|snapshot| {
            snapshot.unread.remove(session);
            snapshot.panes.insert(session.to_owned(), listed.clone())
        });
        Ok(listed)
    }

    fn list_terminal_panes(&self, session: &str) -> Result<Vec<ListedPane>, HostError> {
        self.list_panes(session).map(terminal_only)
    }

    #[track_caller]
    fn run_in_session(
        &self,
        session: &str,
        pane: Option<u32>,
        rest: &[&str],
    ) -> Result<String, HostError> {
        let mut args = vec!["-s", session];
        args.extend_from_slice(rest);
        let pane = pane.map(|number| number.to_string());
        self.exec(pane.as_deref(), &args)
    }

    #[track_caller]
    fn run_on_pane(&self, surface: &SurfaceId, rest: &[&str]) -> Result<String, HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let target = terminal_target(number);
        let mut args = vec!["action"];
        args.extend_from_slice(rest);
        args.extend(["--pane-id", &target]);
        self.named(session, self.run_in_session(session, None, &args))
    }

    fn write_chars(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let target = terminal_target(number);
        self.named(
            session,
            self.run_in_session(
                session,
                None,
                &["action", "write-chars", "--pane-id", &target, "--", text],
            ),
        )
        .map(drop)
    }

    fn send_keys(&self, surface: &SurfaceId, key: &str) -> Result<(), HostError> {
        self.run_on_pane(surface, &["send-keys", key]).map(drop)
    }

    fn run_program(
        &self,
        session: &str,
        pane: Option<u32>,
        flags: &[&str],
        cwd: Option<&Path>,
        label: &str,
        argv: &[String],
    ) -> Result<u32, HostError> {
        let cwd = cwd.map(|cwd| cwd.display().to_string());
        let mut words = vec!["run", "--close-on-exit", "--no-focus"];
        if let Some(cwd) = &cwd {
            words.extend(["--cwd", cwd]);
        }
        words.extend(["--name", label]);
        words.extend_from_slice(flags);
        words.push("--");
        words.extend(argv.iter().map(String::as_str));
        let printed = match self.run_in_session(session, pane, &words) {
            Err(error) if error.is_timeout() => {
                return self
                    .new_pane(session, label, argv, self.late_until())?
                    .ok_or(error);
            }
            other => other?,
        };
        if let Some(number) = pane_number(&printed) {
            return Ok(number);
        }
        if printed.trim().is_empty()
            && let Some(number) =
                self.new_pane(session, label, argv, self.clock.now() + RUN_LOOKUP)?
        {
            return Ok(number);
        }
        Err(HostError::Missing(format!(
            "`zellij run` in session `{session}` printed `{}`, not a pane id",
            printed.trim()
        )))
    }

    /// The newest terminal pane of `session` titled `label` that runs `argv` and was not known before: where a `zellij run`
    /// that printed no pane id, right after a client attached or left, or was answered late put its pane. Looks until
    /// `until`, since the pane may come up later.
    ///
    /// A pane this host made before has a label file, so an older one of the same title is never taken for the new one.
    fn new_pane(
        &self,
        session: &str,
        label: &str,
        argv: &[String],
        until: Duration,
    ) -> Result<Option<u32>, HostError> {
        let mut pause = LATE_PAUSE;
        loop {
            let found = self
                .list_panes_until(session, until)?
                .into_iter()
                .filter(|pane| {
                    pane.is_terminal() && !pane.exited && pane.title == label && pane.runs(argv)
                })
                .map(|pane| pane.id)
                .filter(|&number| self.read_label(session, number).is_none())
                .max();
            if found.is_some() || self.clock.now() >= until {
                return Ok(found);
            }
            self.pause(&mut pause, until);
        }
    }

    fn split_pane_number(
        &self,
        session: &str,
        pane: u32,
        down: bool,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        let all = self.list_panes(session)?;
        self.close_floating_plugins(session, &all);
        let panes: Vec<&ListedPane> = all.iter().filter(|pane| pane.is_terminal()).collect();
        let cwd = pane_numbered(panes.iter().copied(), pane)
            .and_then(|listed| listed.pane_cwd.clone())
            .map(PathBuf::from);
        let argv = [self.shell.display().to_string()];
        let direction = if down { "down" } else { "right" };
        let created = self.run_program(
            session,
            Some(pane),
            &["--direction", direction],
            cwd.as_deref(),
            "shell",
            &argv,
        )?;
        self.write_label(session, created, "shell")?;
        let id = surface_id(session, created);
        Ok((PaneId(id.clone()), SurfaceId(id)))
    }

    fn close_floating_plugins(&self, session: &str, listed: &[ListedPane]) {
        for pane in listed.iter().filter(|pane| pane.is_floating_plugin()) {
            let target = format!("plugin_{}", pane.id);
            drop(self.run_in_session(
                session,
                None,
                &["action", "close-pane", "--pane-id", &target],
            ));
        }
    }

    fn tabs(&self, session: &str) -> Result<Vec<ListedTab>, HostError> {
        self.unless_unread(session, || self.tabs_afresh(session))
    }

    /// The tabs of `session` asked of Zellij, even when the pass could not read the session.
    fn tabs_afresh(&self, session: &str) -> Result<Vec<ListedTab>, HostError> {
        self.tabs_until(session, self.late_until())
    }

    fn tabs_until(&self, session: &str, until: Duration) -> Result<Vec<ListedTab>, HostError> {
        let args = ["-s", session, "action", "list-tabs", "-j"];
        let text = self.exec_until(None, &args, until)?;
        parse_tabs(&text).map_err(|source| HostError::Parse {
            command: args.join(" "),
            source,
        })
    }

    fn has_client(&self, session: &str) -> Result<bool, HostError> {
        self.has_client_until(session, self.late_until())
    }

    fn has_client_until(&self, session: &str, until: Duration) -> Result<bool, HostError> {
        match self.exec_until(None, &["-s", session, "action", "list-clients"], until) {
            Ok(text) => Ok(!parse_clients(&text).is_empty()),
            Err(error) if is_no_client(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Waits until the hidden client is listed. A late answer says nothing about it, so the wait goes on for as long as a
    /// late question is asked again, and ends with the late answer when that was the last one.
    fn wait_for_client(&self, session: &str) -> Result<(), HostError> {
        let step = Duration::from_millis(100);
        let start = self.clock.now();
        loop {
            let (wait, error) = match self.has_client_until(session, self.clock.now()) {
                Ok(true) => return Ok(()),
                Ok(false) => (
                    self.client_wait,
                    HostError::Missing(format!(
                        "the hidden client of session `{session}` did not attach within {} ms",
                        self.client_wait.as_millis()
                    )),
                ),
                Err(error) if error.is_timeout() => (self.client_wait.max(self.late_wait), error),
                Err(error) => return Err(error),
            };
            if self.clock.now().saturating_sub(start) >= wait {
                return Err(error);
            }
            self.clock.sleep(step);
        }
    }

    /// Asks for a tab and returns it, or `None` when none came of it. The hidden client a session without one needs stays
    /// until the tab is found, since a late `new-tab` makes its tab only while a client is attached.
    fn try_new_tab(
        &self,
        session: &str,
        title: &str,
        cwd: &Path,
    ) -> Result<Option<u32>, HostError> {
        let client = if self.has_client(session)? {
            None
        } else {
            self.forget_snapshot();
            let client = self.runner.hidden_client(session)?;
            self.wait_for_client(session)?;
            Some(client)
        };
        let made = self.send_new_tab(session, title, cwd);
        drop(client);
        made
    }

    /// Sends one `new-tab`. When the answer is late the tab is looked for by its title, and the late answer is returned when
    /// it does not come up, so the caller never sends another.
    fn send_new_tab(
        &self,
        session: &str,
        title: &str,
        cwd: &Path,
    ) -> Result<Option<u32>, HostError> {
        let cwd = cwd.display().to_string();
        let words = [
            "action",
            "new-tab",
            "--name",
            title,
            "--cwd",
            &cwd,
            "--no-focus",
        ];
        let printed = match self.run_in_session(session, None, &words) {
            Err(error) if error.is_timeout() => {
                return self.late_tab(session, title)?.ok_or(error).map(Some);
            }
            other => other?,
        };
        let Ok(tab) = printed.trim().parse::<u32>() else {
            return Ok(None);
        };
        Ok(self
            .tabs(session)?
            .iter()
            .any(|listed| listed.tab_id == tab)
            .then_some(tab))
    }

    /// The tab titled `title` that a late answer left open whether it is made, looked for until a late question is given up.
    fn late_tab(&self, session: &str, title: &str) -> Result<Option<u32>, HostError> {
        let until = self.late_until();
        let mut pause = LATE_PAUSE;
        loop {
            let found = titled(&self.tabs_until(session, until)?, title);
            if found.is_some() || self.clock.now() >= until {
                return Ok(found);
            }
            self.pause(&mut pause, until);
        }
    }

    fn tab_id_by_title(&self, session: &str, title: &str) -> Result<Option<u32>, HostError> {
        Ok(titled(&self.tabs(session)?, title))
    }

    fn new_tab(&self, session: &str, title: &str, cwd: &Path) -> Result<u32, HostError> {
        for _ in 0..2 {
            if let Some(tab) = self.try_new_tab(session, title, cwd)? {
                return Ok(tab);
            }
            if let Some(tab) = self.tab_id_by_title(session, title)? {
                return Ok(tab);
            }
        }
        Err(HostError::Missing(format!(
            "`new-tab` in session `{session}` made no tab twice"
        )))
    }

    /// Whether `session`, or its tab `tab`, holds a terminal pane. A tab whose last program ended with no client
    /// attached may stay with only its plugins, and no pane opens in it. `Some(false)` only when Zellij answered without
    /// one for [`TERMINAL_WAIT`], since another process may just be creating it; a listing that fails or is late says
    /// nothing.
    fn holds_terminal(&self, session: &str, tab: Option<u32>) -> Option<bool> {
        let until = self.clock.now() + TERMINAL_WAIT;
        loop {
            let listed = self.list_panes_until(session, self.clock.now()).ok()?;
            if listed
                .iter()
                .any(|pane| pane.is_terminal() && pane.in_tab(tab))
            {
                return Some(true);
            }
            if self.clock.now() >= until {
                return Some(false);
            }
            self.clock.sleep(Duration::from_millis(200));
        }
    }

    /// Drops what is kept about a session that ended, whose pane numbers start over when it is made again.
    fn forget_session(&self, session: &str) {
        drop(std::fs::remove_dir_all(self.labels.join(session)));
        if let Ok(mut resets) = self.resets.lock() {
            resets.push(session.to_owned());
        }
    }

    fn ensure_project_tab(
        &self,
        session: &str,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        let (_, created) = self.ensure_workspace(session, cwd)?;
        let mut tabs = self.tabs(session)?;
        if created {
            tabs.sort_by_key(|tab| tab.position);
            let first = tabs.first().ok_or_else(|| {
                HostError::Missing(format!("the new session `{session}` has no tab"))
            })?;
            let id = first.tab_id.to_string();
            let renamed = match self.run_in_session(
                session,
                None,
                &["action", "rename-tab-by-id", &id, title],
            ) {
                Err(error) if error.is_timeout() => self
                    .late_tab(session, title)
                    .and_then(|tab| tab.map(drop).ok_or(error)),
                other => other.map(drop),
            };
            if let Err(error) = renamed {
                drop(self.close_workspace(&tab_workspace(session, first.tab_id)));
                return Err(error);
            }
            return Ok((tab_workspace(session, first.tab_id), true));
        }
        if let Some(open) = tabs.iter().find(|tab| tab_title(&tab.name) == title) {
            let found = tab_workspace(session, open.tab_id);
            if self.holds_terminal(session, Some(open.tab_id)) != Some(false) {
                return Ok((found, false));
            }
            let last = tabs.len() == 1;
            self.close_workspace(&found)?;
            self.record_note(format!(
                "closed the tab `{title}` of the Zellij session `{session}`, which held no terminal pane"
            ));
            self.forget_snapshot();
            if last
                || self
                    .session_list_afresh()
                    .is_ok_and(|list| !list.is_live(session))
            {
                self.forget_session(session);
                return self.ensure_project_tab(session, title, cwd);
            }
        }
        let tab = self.new_tab(session, title, cwd)?;
        Ok((tab_workspace(session, tab), true))
    }

    fn project_tab_or_session(
        &self,
        session: &str,
        title: &str,
        fallback: &str,
        cwd: &Path,
    ) -> Result<((WorkspaceId, bool), bool), HostError> {
        match self.ensure_project_tab(session, title, cwd) {
            Ok(found) => Ok((found, true)),
            Err(error) if error.forbids_fallback() => Err(error),
            Err(error) => {
                self.record_note(format!(
                    "could not open the tab `{title}` in the Zellij session `{session}` ({error}); fell back to the session `{}`",
                    session_name(fallback)
                ));
                self.ensure_workspace(fallback, cwd)
                    .map(|found| (found, false))
            }
        }
    }

    fn tab_id_of_pane(&self, session: &str, number: u32) -> Result<Option<u32>, HostError> {
        let listed = self.list_panes(session)?;
        Ok(
            pane_numbered(listed.iter().filter(|pane| pane.is_terminal()), number)
                .and_then(|pane| pane.tab_id),
        )
    }

    fn set_tab_blocked_mark(
        &self,
        session: &str,
        tab: Option<u32>,
        blocked: bool,
    ) -> Result<(), HostError> {
        let Some(tab) = tab else {
            return Ok(());
        };
        if blocked && (!self.tabbed() || self.has_sidebar_in(session)?) {
            return Ok(());
        }
        let Some(listed) = self
            .tabs(session)?
            .into_iter()
            .find(|listed| listed.tab_id == tab)
        else {
            return Ok(());
        };
        let base = tab_title(&listed.name);
        let wanted = if blocked {
            format!("{base}{TAB_BLOCKED}")
        } else {
            base.to_owned()
        };
        if wanted == listed.name {
            return Ok(());
        }
        let id = tab.to_string();
        tolerate_gone(
            self.run_in_session(session, None, &["action", "rename-tab-by-id", &id, &wanted])
                .map(drop),
        )
    }

    /// Whether `session` lists the sidebar's pane, which marks a blocked pane itself. Never without a sidebar.
    fn has_sidebar_in(&self, session: &str) -> Result<bool, HostError> {
        Ok(self.sidebar.is_some() && self.list_panes(session)?.iter().any(ListedPane::is_sidebar))
    }

    fn first_pane_of_layout(&self, session: &str, tab: Option<u32>) -> Result<u32, HostError> {
        let listed: Vec<ListedPane> = self
            .list_panes(session)?
            .into_iter()
            .filter(|pane| pane.in_tab(tab))
            .collect();
        let tree = pane_tree(session, &listed)
            .ok_or_else(|| HostError::Missing(format!("session `{session}` has no pane")))?;
        let cell = tree
            .cells()
            .into_iter()
            .next()
            .ok_or_else(|| HostError::Missing(format!("session `{session}` has no pane")))?;
        parse_pane_id(cell.pane.as_str()).map(|(_, number)| number)
    }

    fn wait_for_session(&self, session: &str) -> Result<(), HostError> {
        let until = self.late_until();
        let mut last = None;
        for attempt in 0..25 {
            match self
                .list_panes_until(session, self.clock.now())
                .map(terminal_only)
            {
                Ok(panes) if !panes.is_empty() => return Ok(()),
                Ok(_) => {}
                Err(error) => last = Some(error),
            }
            if self.clock.now() >= until {
                break;
            }
            if attempt < 24 {
                self.clock.sleep(Duration::from_millis(200));
            }
        }
        Err(last
            .unwrap_or_else(|| HostError::Missing(format!("session `{session}` opened no pane"))))
    }

    /// Creates the detached session `name` and waits for its pane: with a sidebar whose files are there, through a
    /// hidden client with its layout, else with `attach -b`.
    fn create_session(&self, name: &str, cwd: &Path) -> Result<(), HostError> {
        if let Some(sidebar) = &self.sidebar {
            if sidebar.layout().is_file() && sidebar.plugin().is_file() {
                let client = self
                    .runner
                    .attach_with_layout(name, cwd, sidebar.layout())?;
                let waited = self.wait_for_session(name);
                drop(client);
                return waited;
            }
            self.record_note(format!(
                "created the Zellij session `{name}` without the sidebar: its layout or plugin file is missing; \
                 run `headwork sidebar install`"
            ));
        }
        self.runner.attach(name, cwd)?;
        self.wait_for_session(name)
    }

    fn prompt_notify(&self, session: &str, pane: u32, text: &str) -> Result<String, HostError> {
        self.run_in_session(
            session,
            Some(pane),
            &[
                "prompt",
                "notify",
                text,
                "--title",
                "headwork",
                "--timeout",
                "10s",
            ],
        )
    }

    fn notify_pane(&self, session: &str, pane: u32, text: &str) -> Result<(), HostError> {
        tolerate_no_client(self.prompt_notify(session, pane, text).map(drop))
    }
}

impl<R: Runner> TerminalHost for Zellij<R> {
    fn begin_pass(&self) {
        if let Ok(mut held) = self.pass.lock() {
            *held = Some(PassSnapshot::default());
        }
    }

    fn end_pass(&self) {
        if let Ok(mut held) = self.pass.lock() {
            *held = None;
        }
    }

    fn ping(&self) -> Result<(), HostError> {
        match self.exec(None, &["--version"]) {
            Ok(_) => Ok(()),
            Err(HostError::Run { .. } | HostError::Failed { .. }) => Err(HostError::NotRunning),
            Err(error) => Err(error),
        }
    }

    fn unreachable_sessions(&self) -> Result<Vec<UnreachableSession>, HostError> {
        let list = self.session_list()?;
        let mut found = Vec::new();
        for listed in &list.live {
            if !matches!(self.is_unreachable(listed), Ok(true)) {
                continue;
            }
            let cached_name = is_session_id(listed)
                .then(|| self.runner.cached_session_name(listed))
                .flatten();
            let shares_name = cached_name
                .as_deref()
                .is_some_and(|name| list.is_live(name));
            found.push(UnreachableSession {
                listed: listed.clone(),
                cached_name,
                shares_name,
                command: end_session_command(&self.runner.program_name(), listed),
            });
        }
        Ok(found)
    }

    fn unread_sessions(&self) -> Result<Vec<UnreadSession>, HostError> {
        let list = self.session_list()?;
        Ok(list
            .live
            .iter()
            .filter_map(|listed| match self.is_unreachable(listed) {
                Err(HostError::Unreadable {
                    session, reason, ..
                }) => Some(UnreadSession { session, reason }),
                Ok(_) | Err(_) => None,
            })
            .collect())
    }

    fn would_hide_sessions(&self) -> bool {
        self.runner.would_hide_sessions()
    }

    fn check_can_open(&self, group: Option<&str>, title: &str) -> Result<(), HostError> {
        let name = group
            .and_then(|group| self.shared_tab(group, title))
            .map_or_else(|| session_name(title), |(session, _)| session);
        let list = self.session_list()?;
        if !list.is_live(&name) {
            return self.may_create(&list, &name).map(drop);
        }
        if self.is_unreachable(&name)? {
            return Err(self.unreachable(&name, None));
        }
        Ok(())
    }

    fn ensure_reachable(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let (session, _) = parse_pane_id(surface.as_str())?;
        let list = self.session_list()?;
        if list.is_live(session) {
            if self.is_unreachable(session)? {
                return Err(self.unreachable(session, None));
            }
            return Ok(());
        }
        self.hidden_under_id(&list, session, Match::Possibly)
            .map_or(Ok(()), Err)
    }

    fn ensure_not_lost(&self, surface: &SurfaceId) -> Result<(), HostError> {
        self.ensure_reachable(surface)?;
        let (session, _) = parse_pane_id(surface.as_str())?;
        let list = self.session_list()?;
        if !list.is_live(session) {
            return Ok(());
        }
        self.hidden_under_id(&list, session, Match::Possibly)
            .map_or(Ok(()), Err)
    }

    fn workspaces(&self) -> Result<Vec<Workspace>, HostError> {
        let mut found = Vec::new();
        for name in self.sessions()? {
            let tabs = if self.tabbed() {
                match self.tabs(&name) {
                    Err(error) if error.is_unreachable() => continue,
                    other => other.unwrap_or_default(),
                }
            } else if matches!(self.is_unreachable(&name), Ok(true)) {
                continue;
            } else {
                Vec::new()
            };
            found.push(Workspace {
                id: WorkspaceId(name.clone()),
                title: name.clone(),
            });
            found.extend(tabs.iter().map(|tab| Workspace {
                id: tab_workspace(&name, tab.tab_id),
                title: self.without_group(&name, tab_title(&tab.name)).to_owned(),
            }));
        }
        Ok(found)
    }

    fn ensure_workspace_in(
        &self,
        group: Option<&str>,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        let Some((session, tab)) = group.and_then(|group| self.shared_tab(group, title)) else {
            return self.ensure_workspace(title, cwd);
        };
        let (found, in_tab) = self.project_tab_or_session(&session, &tab, title, cwd)?;
        if in_tab {
            self.touch(&session);
        }
        Ok(found)
    }

    fn ensure_control_tab(
        &self,
        workspace: &str,
        title: &str,
        cwd: &Path,
    ) -> Result<(WorkspaceId, bool), HostError> {
        let Some(session) = self.control_session() else {
            return self.ensure_workspace(workspace, cwd);
        };
        self.project_tab_or_session(&session, title, workspace, cwd)
            .map(|(found, _)| found)
    }

    fn control_session(&self) -> Option<String> {
        match self.grouping {
            Grouping::PerTask => None,
            Grouping::PerProject => Some(CONTROL_SESSION.to_owned()),
            Grouping::One => Some(self.one_session().to_owned()),
        }
    }

    fn attach_terminal(&self, session: &str) -> Result<(), HostError> {
        self.forget_snapshot();
        if self.runner.would_hide_sessions() && !self.session_list()?.is_live(session) {
            return Err(HostError::Elevated {
                session: session.to_owned(),
            });
        }
        self.runner.attach_foreground(session)
    }

    fn end_own_session(&self) -> Result<bool, HostError> {
        let Some(own) = &self.own_session else {
            return Ok(true);
        };
        let sessions = self.session_list_afresh()?;
        if !sessions.is_live(own) && !sessions.is_exited(own) {
            return Ok(true);
        }
        self.end_session(own)?;
        drop(std::fs::remove_dir_all(self.labels.join(own)));
        Ok(false)
    }

    fn end_control_sessions(&self, workspaces: &[&str]) -> Result<Vec<String>, HostError> {
        let sessions = self.session_list()?;
        let names = std::iter::once(CONTROL_SESSION.to_owned())
            .filter(|_| self.tabbed())
            .chain(workspaces.iter().map(|workspace| session_name(workspace)))
            .filter(|name| name != self.one_session());
        let mut ended = Vec::new();
        let mut failure = None;
        for name in names {
            if !sessions.is_live(&name) && !sessions.is_exited(&name) {
                continue;
            }
            let killed = self.end_session(&name);
            drop(std::fs::remove_dir_all(self.labels.join(&name)));
            drop(std::fs::remove_file(self.touched_marker(&name)));
            match killed {
                Ok(()) => ended.push(name),
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        match failure {
            None => Ok(ended),
            Some(error) => Err(HostError::Failed {
                command: "end-control-sessions".to_owned(),
                message: format!("ended {}; then: {error}", ended.join(", ")),
            }),
        }
    }

    fn ensure_workspace(&self, title: &str, cwd: &Path) -> Result<(WorkspaceId, bool), HostError> {
        let name = session_name(title);
        let sessions = self.session_list()?;
        let live = sessions.is_live(&name);
        if live && self.holds_terminal(&name, None) != Some(false) {
            self.touch(&name);
            return Ok((WorkspaceId(name), false));
        }
        for note in self.may_create(&sessions, &name)? {
            self.record_note(note);
        }
        if live {
            self.end_session(&name)?;
            self.forget_session(&name);
            self.record_note(format!(
                "ended the Zellij session `{name}`, which held no terminal pane, before creating it again"
            ));
        } else if sessions.is_exited(&name) {
            self.send_session_verb("delete-session", &name)?;
            self.forget_session(&name);
            self.record_note(format!(
                "deleted the exited Zellij session `{name}` before creating it again, so its old panes are not resurrected"
            ));
        }
        drop(std::fs::remove_file(self.touched_marker(&name)));
        self.forget_snapshot();
        self.create_session(&name, cwd)?;
        self.close_floating_plugins(&name, &self.list_panes(&name)?);
        self.touch(&name);
        Ok((WorkspaceId(name), true))
    }

    fn spawn(
        &self,
        workspace: &WorkspaceId,
        cwd: &Path,
        label: &str,
        argv: &[String],
        target: &Target,
    ) -> Result<Pane, HostError> {
        let (session, tab) = workspace_parts(workspace.as_str())?;
        let tab = tab.map(|tab| tab.to_string());
        let in_tab: Vec<&str> = tab
            .as_deref()
            .map_or_else(Vec::new, |tab| vec!["--tab-id", tab]);
        let (near, flags, replaced): (Option<u32>, &[&str], bool) = match target {
            Target::Tab => (None, &in_tab, false),
            Target::Pane { pane, replace_tab } => {
                let (pane_session, number) = parse_pane_id(pane.as_str())?;
                if pane_session != session {
                    return Err(HostError::Missing(format!(
                        "pane `{pane}` is not in workspace `{workspace}`"
                    )));
                }
                if *replace_tab {
                    (Some(number), &["--in-place", "--close-replaced-pane"], true)
                } else {
                    (Some(number), &["--stacked"], false)
                }
            }
        };
        let created = self.run_program(session, near, flags, Some(cwd), label, argv)?;
        self.write_label(session, created, label)?;
        self.touch(session);
        if let (true, Some(old)) = (replaced, near) {
            self.drop_label(session, old);
        }
        let id = surface_id(session, created);
        Ok(Pane {
            agent: AgentId(id.clone()),
            surface: SurfaceId(id),
            workspace: Some(workspace.clone()),
            label: label.to_owned(),
            command: command_line(argv),
            running: true,
            pid: None,
            started_ms: now_ms(),
        })
    }

    fn layout(&self, workspace: &WorkspaceId) -> Result<PaneTree, HostError> {
        let (session, tab) = workspace_parts(workspace.as_str())?;
        let listed: Vec<ListedPane> = self
            .list_panes(session)?
            .into_iter()
            .filter(|pane| pane.in_tab(tab))
            .collect();
        pane_tree(session, &listed)
            .ok_or_else(|| HostError::Missing(format!("workspace `{workspace}` has no pane")))
    }

    fn split(&self, beside: &SurfaceId, down: bool) -> Result<(PaneId, SurfaceId), HostError> {
        let (session, number) = parse_pane_id(beside.as_str())?;
        let tab = self.tab_id_of_pane(session, number)?;
        let first = self.first_pane_of_layout(session, tab)?;
        self.split_pane_number(session, first, down)
    }

    fn split_pane(
        &self,
        workspace: &WorkspaceId,
        pane: &PaneId,
    ) -> Result<(PaneId, SurfaceId), HostError> {
        let (session, number) = parse_pane_id(pane.as_str())?;
        if session != workspace_parts(workspace.as_str())?.0 {
            return Err(HostError::Missing(format!(
                "pane `{pane}` is not in workspace `{workspace}`"
            )));
        }
        self.split_pane_number(session, number, false)
    }

    fn close_pane(&self, pane: &PaneId) -> Result<(), HostError> {
        self.close_surface(&SurfaceId(pane.as_str().to_owned()))
    }

    fn panes(&self) -> Result<Vec<Pane>, HostError> {
        let mut programs = Vec::new();
        for session in self.sessions()? {
            let Some(listed) = unless_absent(self.list_panes(&session))? else {
                continue;
            };
            self.prune_labels(&session, &listed);
            for pane in listed.iter().filter(|pane| pane.is_terminal()) {
                let label = self.read_label(&session, pane.id);
                if label.is_none() && !pane.is_program() {
                    continue;
                }
                let id = surface_id(&session, pane.id);
                let workspace = pane.tab_id.filter(|_| self.tabbed()).map_or_else(
                    || WorkspaceId(session.clone()),
                    |tab| tab_workspace(&session, tab),
                );
                programs.push(Pane {
                    agent: AgentId(id.clone()),
                    surface: SurfaceId(id),
                    workspace: Some(workspace),
                    label: label.unwrap_or_else(|| pane.title.clone()),
                    command: pane.command(),
                    running: !pane.exited,
                    pid: None,
                    started_ms: None,
                });
            }
        }
        Ok(programs)
    }

    fn surfaces(&self, workspace: &WorkspaceId) -> Result<Vec<SurfaceId>, HostError> {
        let (session, tab) = workspace_parts(workspace.as_str())?;
        let listed = match self.named(session, self.list_terminal_panes(session)) {
            Ok(listed) => listed,
            Err(error) if is_gone(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(listed
            .into_iter()
            .filter(|pane| pane.in_tab(tab))
            .map(|pane| SurfaceId(surface_id(session, pane.id)))
            .collect())
    }

    fn surface_states(&self) -> Result<Vec<SurfaceState>, HostError> {
        let mut states = Vec::new();
        for session in self.sessions()? {
            let Some(listed) = unless_absent(self.list_terminal_panes(&session))? else {
                continue;
            };
            for pane in listed
                .iter()
                .filter(|pane| pane.is_program() && !pane.exited)
            {
                let state = pane.state();
                states.push(SurfaceState {
                    surface: SurfaceId(surface_id(&session, pane.id)),
                    state: state.to_owned(),
                    session_id: pane.session_id(),
                    blocked_reason: if state == "blocked" {
                        pane.blocked_reason()
                    } else {
                        None
                    },
                });
            }
        }
        Ok(states)
    }

    fn read_screen(&self, surface: &SurfaceId, lines: u32) -> Result<Screen, HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let listed = self.named(session, self.list_terminal_panes(session))?;
        let pane = pane_numbered(&listed, number);
        let dump = self.run_on_pane(surface, &["dump-screen"])?;
        Ok(viewport_screen(
            &dump,
            pane.and_then(ListedPane::columns),
            pane.and_then(ListedPane::cursor_cell),
            lines,
        ))
    }

    fn send_text(&self, surface: &SurfaceId, text: &str) -> Result<(), HostError> {
        self.write_chars(surface, text)
    }

    fn send_key(&self, surface: &SurfaceId, key: Key) -> Result<(), HostError> {
        match key {
            Key::Enter => self.send_keys(surface, "Enter"),
            Key::Escape => self.send_keys(surface, "Esc"),
            Key::Char(c) => self.write_chars(surface, &c.to_string()),
            Key::Ctrl(c) => {
                let letter = ctrl_key_letter(c)
                    .ok_or_else(|| HostError::Missing(format!("no Ctrl key for `{c}`")))?;
                self.send_keys(surface, &format!("Ctrl {letter}"))
            }
        }
    }

    fn focus(
        &self,
        _workspace: Option<&WorkspaceId>,
        surface: &SurfaceId,
    ) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let target = terminal_target(number);
        self.run_in_session(session, None, &["action", "focus-pane-id", &target])
            .map(drop)
    }

    fn rename_surface(&self, surface: &SurfaceId, title: &str) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let target = terminal_target(number);
        self.named(
            session,
            self.run_in_session(
                session,
                None,
                &["action", "rename-pane", "--pane-id", &target, title],
            ),
        )
        .map(drop)
    }

    fn close_surface(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let closed = self.run_on_pane(surface, &["close-pane"]).map(drop);
        self.drop_label(session, number);
        tolerate_gone(closed)
    }

    fn close_workspace(&self, workspace: &WorkspaceId) -> Result<(), HostError> {
        let (session, tab) = workspace_parts(workspace.as_str())?;
        if let Some(tab) = tab {
            let id = tab.to_string();
            let closed = self.run_in_session(session, None, &["action", "close-tab-by-id", &id]);
            return tolerate_gone(self.named(session, closed).map(drop));
        }
        if self.is_shared(session) {
            let text = format!(
                "kept the shared Zellij session `{session}`: closing the bare workspace `{session}` would end every tab in it"
            );
            self.record_note(text.clone());
            self.record_event(EVENT_SHARED_SESSION_KEPT, text);
            return Ok(());
        }
        self.end_session(session)?;
        drop(std::fs::remove_dir_all(self.labels.join(session)));
        Ok(())
    }

    fn kill_agent(&self, agent: &AgentId) -> Result<(), HostError> {
        self.close_surface(&SurfaceId(agent.as_str().to_owned()))
    }

    fn show_blocked(
        &self,
        surface: &SurfaceId,
        question: &str,
        choices: &[Choice],
    ) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let Some(listed) = unless_gone(self.named(session, self.list_terminal_panes(session)))?
        else {
            return Ok(());
        };
        let Some(pane) = pane_numbered(&listed, number) else {
            return Ok(());
        };
        let answers = choices
            .iter()
            .map(|choice| {
                if choice.label.starts_with(&choice.key) {
                    choice.label.clone()
                } else {
                    format!("{} {}", choice.key, choice.label)
                }
            })
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let shown = if answers.is_empty() {
            question.to_owned()
        } else {
            format!("{question} ({answers})")
        };
        let base = pane
            .title
            .split_once(BLOCKED_MARK)
            .map_or(pane.title.as_str(), |(base, _)| base);
        tolerate_gone(self.rename_surface(surface, &format!("{base}{BLOCKED_MARK}{shown}")))?;
        drop(self.set_tab_blocked_mark(session, pane.tab_id, true));
        self.notify_pane(session, number, &format!("needs you: {shown}"))
    }

    fn clear_blocked(&self, surface: &SurfaceId) -> Result<(), HostError> {
        let (session, number) = parse_pane_id(surface.as_str())?;
        let Some(listed) = unless_gone(self.named(session, self.list_terminal_panes(session)))?
        else {
            return Ok(());
        };
        let Some(pane) = pane_numbered(&listed, number) else {
            return Ok(());
        };
        if let Some((base, _)) = pane.title.split_once(BLOCKED_MARK) {
            tolerate_gone(self.rename_surface(surface, base))?;
        }
        let still_waiting = listed.iter().any(|other| {
            other.id != number && other.tab_id == pane.tab_id && other.title.contains(BLOCKED_MARK)
        });
        if !still_waiting {
            drop(self.set_tab_blocked_mark(session, pane.tab_id, false));
        }
        Ok(())
    }

    fn workspace_exists(&self, workspace: &WorkspaceId) -> Result<bool, HostError> {
        let (session, tab) = workspace_parts(workspace.as_str())?;
        let list = self.session_list()?;
        if !list.is_live(session) {
            return self
                .hidden_under_id(&list, session, Match::ByName)
                .map_or(Ok(false), Err);
        }
        if tab.is_none() && self.is_unreachable(session)? {
            return Err(self.unreachable(session, None));
        }
        let Some(tab) = tab else {
            return Ok(true);
        };
        Ok(unless_gone(self.tabs(session))?
            .is_some_and(|tabs| tabs.iter().any(|listed| listed.tab_id == tab)))
    }

    fn show_state(&self, surface: &SurfaceId, state: &SidebarState) -> Result<(), HostError> {
        if self.sidebar.is_none() {
            return Ok(());
        }
        let (session, number) = parse_pane_id(surface.as_str())?;
        let tasks: Vec<_> = state
            .status
            .tasks()
            .iter()
            .take(SIDEBAR_TASKS)
            .map(|task| {
                serde_json::json!({
                    "id": cut_to(&task.id, SIDEBAR_TASK_ID),
                    "state": "running",
                    "label": cut_to(&task.label, SIDEBAR_TASK_LABEL),
                    "holds": true,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "v": 1,
            "source": sidebar_source(&state.status),
            "pane": { "type": "terminal", "id": number },
            "status": state.status.as_str(),
            "repo": state.project,
            "branch": "",
            "msg": cut_text(&state.message),
            "task": cut_text(&state.task),
            "tasks": { "snapshot": true, "items": tasks },
        })
        .to_string();
        let args = [
            "-s",
            session,
            "pipe",
            "--name",
            SIDEBAR_PIPE,
            "--",
            &payload,
        ];
        match self.runner.send(&args, PIPE_DEADLINE) {
            Err(error) if is_denial(&error) => Ok(()),
            other => other,
        }
    }

    fn session_clients(&self, session: &str) -> Result<Vec<u32>, HostError> {
        match self.clients(session) {
            Err(error) if is_no_client(&error) || is_gone(&error) => Ok(Vec::new()),
            other => other,
        }
    }

    fn take_reset_sessions(&self) -> Vec<String> {
        self.resets
            .lock()
            .map(|mut resets| std::mem::take(&mut *resets))
            .unwrap_or_default()
    }

    fn take_notes(&self) -> Vec<String> {
        self.notes
            .lock()
            .map(|mut notes| std::mem::take(&mut *notes))
            .unwrap_or_default()
    }

    fn take_events(&self) -> Vec<HostEvent> {
        self.events
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }

    fn touch_untouched(&self) -> Result<(), HostError> {
        for session in self.sessions_to_touch()? {
            if self.touch_deferred_now(&session) {
                continue;
            }
            if self.has_client(&session).unwrap_or(true) || !self.touch(&session) {
                self.defer_touch(&session);
            }
        }
        Ok(())
    }

    fn session_deleted(&self, surface: &SurfaceId) -> bool {
        let Ok((session, _)) = parse_pane_id(surface.as_str()) else {
            return false;
        };
        let Ok(sessions) = self.session_list() else {
            return false;
        };
        self.labels.join(session).is_dir()
            && !sessions.is_live(session)
            && !sessions.is_exited(session)
            && self
                .hidden_under_id(&sessions, session, Match::Possibly)
                .is_none()
    }

    fn notify(&self, text: &str) -> Result<(), HostError> {
        let sessions = self.sessions()?;
        let mut delivered = false;
        let mut failed = None;
        for session in &sessions {
            match self.notify_session(session, text) {
                Ok(true) => delivered = true,
                Ok(false) => {}
                Err(error) => failed = Some(error),
            }
        }
        if delivered {
            return Ok(());
        }
        Err(failed.unwrap_or_else(|| HostError::Failed {
            command: "prompt notify".to_owned(),
            message: format!("{NO_CLIENT} to any session to answer the prompt"),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;
    use std::process::Command;

    use super::{Cli, MSYS2_ARG_CONV_VAR, terminal_defaults};

    #[cfg(unix)]
    #[test]
    fn a_bare_environment_gets_terminal_defaults() {
        let defaults = terminal_defaults(|_| false);
        let names: Vec<&str> = defaults.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            ["TERM", "COLORTERM", "LANG"],
            "all three are missing"
        );
        assert!(
            defaults
                .iter()
                .any(|(name, value)| *name == "TERM" && *value == "xterm-256color")
        );
        assert!(
            defaults
                .iter()
                .any(|(name, value)| *name == "COLORTERM" && *value == "truecolor")
        );
        assert!(
            defaults
                .iter()
                .any(|(name, value)| *name == "LANG" && value.ends_with("UTF-8"))
        );
    }

    #[test]
    fn only_the_server_of_an_eval_session_gets_the_login_token() {
        let names = ["HEADWORK_EVAL_TOKEN", "HEADWORK_TASK", "CLAUDE_X", "PATH"];
        assert_eq!(
            super::server_variables_to_drop(names, &["attach", "-b", "hw-eval-case"]),
            ["HEADWORK_TASK", "CLAUDE_X"],
            "an eval session"
        );
        for session in ["headwork-all", "my-hw-eval-case"] {
            assert_eq!(
                super::server_variables_to_drop(names, &["attach", "-b", session]),
                ["HEADWORK_EVAL_TOKEN", "HEADWORK_TASK", "CLAUDE_X"],
                "{session}"
            );
        }
    }

    #[test]
    fn variables_already_set_are_kept() {
        assert!(terminal_defaults(|_| true).is_empty(), "nothing is missing");
        let only_lc_all = terminal_defaults(|name| name == "LC_ALL");
        assert!(
            only_lc_all.iter().all(|(name, _)| *name != "LANG"),
            "LC_ALL stands in for LANG"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_server_command_carries_the_defaults_only_for_missing_variables() {
        let cli = Cli::locate(Some(Path::new("zellij")));
        let command = cli.server_command(&["attach", "-b", "s"]);
        let set: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_some())
            .map(|(key, _)| key)
            .collect();
        for (name, _) in terminal_defaults(super::set_in_environment) {
            assert!(
                set.contains(&OsStr::new(name)),
                "{name} is set on the command"
            );
        }
    }

    fn value(command: &Command) -> Option<String> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(MSYS2_ARG_CONV_VAR))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    fn removed(command: &Command) -> bool {
        command
            .get_envs()
            .any(|(key, value)| key == OsStr::new(MSYS2_ARG_CONV_VAR) && value.is_none())
    }

    #[test]
    fn the_cli_call_keeps_its_arguments_unconverted() {
        let cli = Cli::locate(Some(Path::new("zellij")));
        let command = cli.command(&["run", "--", "/s/Code/x"]);
        assert_eq!(value(&command).as_deref(), Some("*"));
    }

    #[test]
    fn a_hung_pipe_ends_at_its_deadline_and_counts_as_sent() {
        let cli = Cli::locate(Some(Path::new("zellij")));
        let mut hung = if cfg!(windows) {
            let mut ping = Command::new("ping");
            ping.args(["-n", "60", "127.0.0.1"]);
            ping
        } else {
            let mut sleep = Command::new("sleep");
            sleep.arg("60");
            sleep
        };
        hung.env_remove("ZELLIJ");
        let started = std::time::Instant::now();
        let sent = cli.run_bounded(hung, &["pipe"], std::time::Duration::from_millis(300));
        assert!(sent.is_ok(), "{sent:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the pipe was not ended"
        );
    }

    #[test]
    fn a_call_that_may_start_the_server_does_not_pass_the_switch_on_to_the_panes() {
        let cli = Cli::locate(Some(Path::new("zellij")));
        assert!(removed(&cli.server_command(&["attach", "-b", "s"])));
        assert!(removed(
            &cli.attach_command(&["attach", "-b", "s"], Path::new("."))
        ));
    }
}
