//! The dashboard's write API (`docs/dashboard.md`, section 8a): loopback `POST` routes that run the backlog's own ops as the
//! user.
//!
//! A hostile page in the user's browser can reach `127.0.0.1`, by a plain form post or through DNS rebinding, so every
//! write must pass, in order: the `Host` check of [`super::dash::reach`]; an `Origin`, when sent, that is this server's
//! own (`https://<name>` for a request `tailscale serve` forwarded from the tailnet name `<name>`); a `Sec-Fetch-Site`,
//! when sent, of `same-origin` or `none`; `Content-Type: application/json`; and the dashboard's [`Token`]
//! in the `X-Headwork-Token` header, compared in constant time. The JSON type and the custom header make a cross-site
//! request need a preflight, and the server answers no `OPTIONS` and sends no CORS header, so the preflight fails. The
//! token reaches the page only in the URL fragment `headwork dash` prints or opens, which no request carries,
//! and no `GET` answer holds it.
//!
//! Each admitted write tries the server's write lock: while another write holds it, the write is answered 503 at once (no
//! worker waits on it), so writes run one at a time and an update's restart waits for the one in flight. Holding the lock,
//! it opens the store writable for that call and runs the same `ops::backlog` function as the CLI, actor user, then logs a
//! [`EVENT_DASH_WRITE`] event naming the action, the items and the outcome; the response is sent before the lock is
//! released ([`HeldAnswer`]). A request refused before admission, or answered 503, writes nothing, not even an event. No
//! route reaches a task operation other than through those ops (a start's spawn, a cancel's drop of the item's own task).

use std::io::{Read, Write as _};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result};
use headwork_adapters::gate::GateError;
use headwork_adapters::git::{GitHost, GitHostError};
use headwork_adapters::host::HostError;
use headwork_adapters::notes::NotesError;
use headwork_adapters::proc::ProcError;
use headwork_adapters::release::ReleaseError;
use headwork_adapters::timed::TimedError;
use headwork_adapters::trust::TrustError;
use headwork_adapters::worktree::WorktreeError;
use headwork_core::backlog::{
    BacklogDate, BacklogOwner, BlockReason, ItemStatus, check_scene, parse_scene,
};
use headwork_core::wip::ColumnKey;
use headwork_core::{Actor, CloseMode, ConfigError, Effort, MergeMode, Model};
use headwork_store::{BacklogEdit, ItemPlan, ItemShape, Store, StoreError, TaskId};
use serde::{Deserialize, Serialize};

use super::Env;
use super::backlog::{self, AddRequest, AnalyzeResult, Change};
use super::dash_actions::{self, Acted, Action, ActionPath, BadBody};
use super::detached::{Detach, SystemDetach};
use super::output_view;
use super::refusal::Refusal;
use super::resume_backlog::{self, Retried};
use super::review_reopen;
use super::spawn::{Outcome, Pumped, pump};
use super::unread;
use crate::home::Home;

pub use headwork_core::guard::dash_write::{TOKEN_FILE_PREFIX, TOKEN_HEADER};

/// The header the page sends after the user confirmed a start despite a dispatch pause.
pub const DESPITE_PAUSE_HEADER: &str = "X-Headwork-Despite-Pause";

/// The event each admitted write logs, actor user: `{action, items, status, error?, warning?, refused?}`, where `refused`
/// lists the ids a write over several items did not change.
pub const EVENT_DASH_WRITE: &str = "dash-write";

/// The largest body a write takes.
pub const BODY_MAX: usize = 16 * 1024;

/// The most ids one analyze or cancel takes.
pub const IDS_MAX: usize = 100;

/// The longest note, reason or answer, in characters.
pub const NOTE_MAX: usize = 2000;

/// The most answers one re-analysis takes.
pub const ANSWERS_MAX: usize = 20;

/// The most note lines one added item takes.
pub const NOTES_MAX: usize = 20;

/// The secret a write must carry: 32 bytes from the system's random source, kept across server runs ([`starting_token`]).
#[derive(Clone, PartialEq, Eq)]
pub struct Token([u8; 32]);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(..)")
    }
}

impl Token {
    /// A fresh token: the random bits of two version-4 UUIDs (the system's random source), 244 random bits.
    #[must_use]
    pub fn random() -> Self {
        let mut bytes = [0_u8; 32];
        let (first, second) = bytes.split_at_mut(16);
        first.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        second.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        Self(bytes)
    }

    /// The token written as 64 hex digits, or `None` for any other text.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.as_bytes();
        if digits.len() != 64 {
            return None;
        }
        let mut bytes = [0_u8; 32];
        let (pairs, _) = digits.as_chunks::<2>();
        for (byte, &[high, low]) in bytes.iter_mut().zip(pairs) {
            let high = hex_value(high)?;
            let low = hex_value(low)?;
            *byte = (high << 4) | low;
        }
        Some(Self(bytes))
    }

    /// The token as 64 lowercase hex digits.
    #[must_use]
    pub fn hex(&self) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(64);
        for byte in self.0 {
            for nibble in [byte >> 4, byte & 0x0f] {
                if let Some(&digit) = DIGITS.get(usize::from(nibble)) {
                    text.push(char::from(digit));
                }
            }
        }
        text
    }

    /// Whether `sent` is this token, compared in constant time over the 32 bytes once it parses.
    #[must_use]
    pub fn matches(&self, sent: &str) -> bool {
        let Some(other) = Self::parse(sent.trim()) else {
            return false;
        };
        self.0
            .iter()
            .zip(other.0.iter())
            .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
            == 0
    }
}

const fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

/// The page's address through `tailscale serve` on the tailnet name `host`, the token in its fragment:
/// `https://<host>/#t=<token>`.
#[must_use]
pub fn tailnet_url(host: &str, token: &Token) -> String {
    format!("https://{host}/#t={}", token.hex())
}

/// The page's address with the token in its fragment: `http://127.0.0.1:<port>/#t=<token>`.
#[must_use]
pub fn page_url(port: u16, token: &Token) -> String {
    format!("http://127.0.0.1:{port}/#t={}", token.hex())
}

/// The file that holds the token of the server on `port`.
#[must_use]
pub fn token_file(home: &Path, port: u16) -> PathBuf {
    home.join(format!("{TOKEN_FILE_PREFIX}{port}"))
}

/// Saves the token of the server on `port` ([`token_file`]), whole or not at all; a failed save leaves the file as it was,
/// since it holds the token kept across runs.
///
/// It is written beside the file and renamed over it. On Unix the file is created readable by the user alone (0600); on
/// Windows it inherits the home folder's access list, which in the user's profile admits the user, the system and
/// administrators.
///
/// # Errors
///
/// Fails when the folder or the file cannot be written.
pub fn save_token(home: &Path, port: u16, token: &Token) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let file = token_file(home, port);
    let temp = home.join(format!(
        "{TOKEN_FILE_PREFIX}{port}.{}.tmp",
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options
        .open(&temp)
        .and_then(|mut out| out.write_all(token.hex().as_bytes()))
        .and_then(|()| std::fs::rename(&temp, &file));
    if let Err(error) = written {
        std::fs::remove_file(&temp).ok();
        return Err(error).with_context(|| format!("writing {}", file.display()));
    }
    Ok(())
}

/// The token saved for the server on `port`, when the file holds one.
#[must_use]
pub fn saved_token(home: &Path, port: u16) -> Option<Token> {
    match read_saved(home, port) {
        Ok(Saved::Holds(token)) => Some(token),
        Ok(Saved::Missing | Saved::Garbled) | Err(_) => None,
    }
}

/// What the token file of a port holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// A token.
    Holds(Token),
    /// No file.
    Missing,
    /// A file that holds no token.
    Garbled,
}

/// Reads the token file of `port`, telling a missing or garbled file from one that could not be read.
///
/// # Errors
///
/// Fails when the file exists but cannot be read (held open by a scanner, access refused).
pub fn read_saved(home: &Path, port: u16) -> std::io::Result<Saved> {
    match std::fs::read_to_string(token_file(home, port)) {
        Ok(text) => Ok(Token::parse(text.trim()).map_or(Saved::Garbled, Saved::Holds)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved::Missing),
        Err(error) => Err(error),
    }
}

/// The dashboard's log file for `port`: `<home>/dash-<port>.log`, the notes of a server that has no console.
#[must_use]
pub fn log_file(home: &Path, port: u16) -> PathBuf {
    home.join(format!("dash-{port}.log"))
}

/// Appends `note` to the dashboard's log ([`log_file`]), after the time in seconds since the Unix epoch; a note that cannot
/// be written is dropped, since the log is the last place it could go.
pub fn log_note(home: &Path, port: u16, note: &str) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file(home, port))
        .and_then(|mut log| writeln!(log, "{seconds} {note}"))
        .ok();
}

/// The token a starting server uses: the one saved for its port, else a fresh one.
///
/// The token outlives the server, so a page or a phone link opened once keeps writing across restarts, updates and
/// resumes; only [`rotate_token`] (or a file lost while no server runs) changes it.
#[must_use]
pub fn starting_token(saved: Option<Token>) -> Token {
    saved.unwrap_or_else(Token::random)
}

/// Replaces the token saved for the server on `port` with a fresh one ([`save_token`]).
///
/// A server running there adopts it within a few seconds ([`Writes::follow_saved`]), and every page or link that holds the
/// old token is read only from then.
///
/// # Errors
///
/// Fails when the folder or the file cannot be written.
pub fn rotate_token(home: &Path, port: u16) -> Result<Token> {
    let token = Token::random();
    save_token(home, port, &token)?;
    Ok(token)
}

/// The page `headwork dash --open` opens for a server already running on a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// The page with the token saved for that port.
    Writable(String),
    /// The read-only page: no token is saved for that port, or the running server does not accept the saved one.
    ReadOnly(String),
}

impl OpenTarget {
    /// The line `headwork dash --open` prints for a server already running on `port`.
    #[must_use]
    pub fn message(&self, port: u16) -> String {
        match self {
            Self::Writable(url) => format!("port {port} is already served; opened {url}"),
            Self::ReadOnly(url) => format!(
                "port {port} is already served; opened {url}, read only: no token this server accepts is saved for port {port}. \
                 For a writable page, stop that server and run `headwork dash --open` again."
            ),
        }
    }

    /// The address to open.
    #[must_use]
    pub fn url(&self) -> &str {
        match self {
            Self::Writable(url) | Self::ReadOnly(url) => url,
        }
    }
}

/// What `headwork dash --open` opens for a server already running on `port`: its page with the token saved for that port
/// when the server accepts it ([`token_accepted`]), else the read-only page.
#[must_use]
pub fn open_target(home: &Path, port: u16) -> OpenTarget {
    accepted_token(home, port).map_or_else(
        || OpenTarget::ReadOnly(format!("http://127.0.0.1:{port}/")),
        |token| OpenTarget::Writable(page_url(port, &token)),
    )
}

/// The token saved for `port`, when the server running there accepts it ([`token_accepted`]).
///
/// `None` when none is saved, nothing serves the port, or the server holds another token (a stale file, or a new server
/// that has not saved yet).
#[must_use]
pub fn accepted_token(home: &Path, port: u16) -> Option<Token> {
    saved_token(home, port).filter(|token| token_accepted(port, token))
}

/// Whether the server running on `port` accepts `token`, asked without any side effect.
///
/// It sends `POST /api/items` with the page's headers and the body `[]`. The server admits the request (origin, JSON
/// type, token), reads the body and parses it before it tries the write lock, opens the store or logs an event; a
/// non-object body fails that parse with 400, while a wrong token fails the admission with 403. So 400 means the token
/// was admitted and nothing ran. Any other answer, a refused connection or a timeout (about one second) means no.
#[must_use]
pub fn token_accepted(port: u16, token: &Token) -> bool {
    probe_status(port, token) == Some(400)
}

fn probe_status(port: u16, token: &Token) -> Option<u16> {
    let timeout = Duration::from_secs(1);
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&address, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!(
        "POST /api/items HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nX-Headwork-Token: {}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]",
        token.hex()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    while line.len() < 64 && !line.ends_with(b"\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            break;
        }
        line.extend_from_slice(&byte);
    }
    String::from_utf8_lossy(&line)
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
}

/// A write a path names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WritePath {
    /// `POST /api/items`: add an idea.
    Add,
    /// `POST /api/items/analyze`: analyze items.
    Analyze,
    /// `POST /api/items/cancel`: cancel items.
    Cancel,
    /// `POST /api/groom`: add a groom ticket and start its explorer.
    Groom,
    /// `POST /api/items/go`: set or clear the go of several items.
    Go,
    /// `POST /api/items/order`: put an item before another, or last.
    Order,
    /// `POST /api/items/<id>/edit`: change an item's fields.
    Edit {
        /// The item.
        id: i64,
    },
    /// `POST /api/items/<id>/depend`: make an item depend on others.
    Depend {
        /// The item.
        id: i64,
    },
    /// `POST /api/items/<id>/undepend`: remove one dependency.
    Undepend {
        /// The item.
        id: i64,
    },
    /// `POST /api/items/<id>/block`: block an item for a decision or an event.
    Block {
        /// The item.
        id: i64,
    },
    /// `POST /api/tasks/<id>/cancel`: drop a task and close it.
    CancelTask {
        /// The task.
        id: i64,
    },
    /// `POST /api/items/<id>/reanalyze`: analyze an item again with the user's note and answers.
    Reanalyze {
        /// The item.
        id: i64,
    },
    /// `POST /api/findings/<id>/reopen`: reverse a review finding decided without the user.
    ReopenFinding {
        /// The finding.
        id: i64,
    },
    /// `POST /api/items/<id>/outputs/<output id>/reread`: store the text of the file an output names again.
    RereadOutput {
        /// The item.
        item: i64,
        /// The output.
        output: i64,
    },
    /// `POST /api/items/<id>/<verb>`, a verb without a body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
    /// A task or machine action (`docs/dashboard.md`, section 8c).
    Action(ActionPath),
    /// `POST /api/limit`: set or clear the WIP limit of a board column.
    Limit,
}

/// What a body-less write does with one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemVerb {
    /// The user's start: the unblock of an analysis under review, else `backlog start` (an idea never analyzed is
    /// refused by the guard).
    Start,
    /// The user's go on an item never analyzed: its task spawns at once from the flags stored on it.
    StartNow,
    /// Park an analysis under review back in the backlog.
    Later,
    /// Respawn the task of an item whose task was lost or ended partial.
    Retry,
    /// Take a blocked item back to where it was.
    Unblock,
    /// Take a done or cancelled item back to the backlog.
    Reopen,
    /// Drop every cancelled dependency of an item blocked `dep_cancelled`.
    DropCancelledDeps,
    /// Mark the results of a finished item read (an epic's children with it).
    Read,
    /// Mark the results of a finished item unread.
    Unread,
    /// Start the dependencies of an item that waits, all or the ones its body chooses.
    StartDeps,
}

impl ItemVerb {
    const fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::StartNow => "start-now",
            Self::Later => "later",
            Self::Retry => "retry",
            Self::Unblock => "unblock",
            Self::Reopen => "reopen",
            Self::DropCancelledDeps => "drop-cancelled-deps",
            Self::Read => "read",
            Self::Unread => "unread",
            Self::StartDeps => "start-deps",
        }
    }

    /// Every verb, in the order of its route word; the match of `word` names each, so a new verb needs a word and a place
    /// here.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Start,
        Self::StartNow,
        Self::Later,
        Self::Retry,
        Self::Unblock,
        Self::Reopen,
        Self::DropCancelledDeps,
        Self::Read,
        Self::Unread,
        Self::StartDeps,
    ];

    /// The verb's place in [`Self::ALL`]. The match names every variant, so a new verb does not compile until it has
    /// one. The test of `ALL` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `ALL` with the ordinal `COUNT`, so a new verb also goes into `ALL` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Start => 0,
            Self::StartNow => 1,
            Self::Later => 2,
            Self::Retry => 3,
            Self::Unblock => 4,
            Self::Reopen => 5,
            Self::DropCancelledDeps => 6,
            Self::Read => 7,
            Self::Unread => 8,
            Self::StartDeps => 9,
        }
    }

    /// How many verbs there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 10;

    fn of(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verb| verb.word() == word)
    }
}

fn positive_id(id: &str) -> Option<i64> {
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    id.parse().ok().filter(|id| *id > 0)
}

impl WritePath {
    /// The write a URL path names, or `None` when it names none. A query string names none.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        if let Some(action) = ActionPath::of(path) {
            return Some(Self::Action(action));
        }
        match path {
            "/api/items" => return Some(Self::Add),
            "/api/items/analyze" => return Some(Self::Analyze),
            "/api/items/cancel" => return Some(Self::Cancel),
            "/api/groom" => return Some(Self::Groom),
            "/api/items/go" => return Some(Self::Go),
            "/api/items/order" => return Some(Self::Order),
            "/api/limit" => return Some(Self::Limit),
            _ => {}
        }
        if let Some(rest) = path.strip_prefix("/api/tasks/") {
            let (id, verb) = rest.split_once('/')?;
            return (verb == "cancel")
                .then(|| positive_id(id))
                .flatten()
                .map(|id| Self::CancelTask { id });
        }
        if let Some(rest) = path.strip_prefix("/api/findings/") {
            let (id, verb) = rest.split_once('/')?;
            return (verb == "reopen")
                .then(|| positive_id(id))
                .flatten()
                .map(|id| Self::ReopenFinding { id });
        }
        let (id, verb) = path.strip_prefix("/api/items/")?.split_once('/')?;
        let id = positive_id(id)?;
        match verb {
            "reanalyze" => return Some(Self::Reanalyze { id }),
            "edit" => return Some(Self::Edit { id }),
            "depend" => return Some(Self::Depend { id }),
            "undepend" => return Some(Self::Undepend { id }),
            "block" => return Some(Self::Block { id }),
            _ => {}
        }
        if let Some(rest) = verb.strip_prefix("outputs/") {
            let (output, action) = rest.split_once('/')?;
            return (action == "reread")
                .then(|| positive_id(output))
                .flatten()
                .map(|output| Self::RereadOutput { item: id, output });
        }
        Some(Self::Item {
            id,
            verb: ItemVerb::of(verb)?,
        })
    }
}

impl WritePath {
    /// The kind's place in [`Self::KINDS`]. The match names every variant, so a new kind does not compile until it has
    /// one. The test of `KINDS` checks that each entry stands at its ordinal, which catches a clash or a gap; it cannot see a
    /// variant left out of `KINDS` with the ordinal `COUNT`, so a new kind also goes into `KINDS` and raises `COUNT`.
    /// Pure.
    #[must_use]
    pub const fn ordinal(self) -> usize {
        match self {
            Self::Add => 0,
            Self::Analyze => 1,
            Self::Cancel => 2,
            Self::Groom => 3,
            Self::Go => 4,
            Self::Order => 5,
            Self::Edit { .. } => 6,
            Self::Depend { .. } => 7,
            Self::Undepend { .. } => 8,
            Self::Block { .. } => 9,
            Self::CancelTask { .. } => 10,
            Self::Reanalyze { .. } => 11,
            Self::ReopenFinding { .. } => 12,
            Self::RereadOutput { .. } => 13,
            Self::Item { .. } => 14,
            Self::Action(_) => 15,
            Self::Limit => 16,
        }
    }

    /// How many kinds of write there are: one more than the largest [`Self::ordinal`].
    pub const COUNT: usize = 17;

    /// One write of every kind, at the place of its [`Self::ordinal`].
    pub const KINDS: [Self; Self::COUNT] = [
        Self::Add,
        Self::Analyze,
        Self::Cancel,
        Self::Groom,
        Self::Go,
        Self::Order,
        Self::Edit { id: 1 },
        Self::Depend { id: 1 },
        Self::Undepend { id: 1 },
        Self::Block { id: 1 },
        Self::CancelTask { id: 1 },
        Self::Reanalyze { id: 1 },
        Self::ReopenFinding { id: 1 },
        Self::RereadOutput { item: 1, output: 1 },
        Self::Item {
            id: 1,
            verb: ItemVerb::Start,
        },
        Self::Action(ActionPath::Clean),
        Self::Limit,
    ];

    /// The URL path that names this write. The match names every variant, so a new one does not compile until it has
    /// its path. Pure.
    #[must_use]
    pub fn sample(self) -> String {
        match self {
            Self::Add => "/api/items".to_owned(),
            Self::Analyze => "/api/items/analyze".to_owned(),
            Self::Cancel => "/api/items/cancel".to_owned(),
            Self::Groom => "/api/groom".to_owned(),
            Self::Go => "/api/items/go".to_owned(),
            Self::Order => "/api/items/order".to_owned(),
            Self::Edit { id } => format!("/api/items/{id}/edit"),
            Self::Depend { id } => format!("/api/items/{id}/depend"),
            Self::Undepend { id } => format!("/api/items/{id}/undepend"),
            Self::Block { id } => format!("/api/items/{id}/block"),
            Self::CancelTask { id } => format!("/api/tasks/{id}/cancel"),
            Self::Reanalyze { id } => format!("/api/items/{id}/reanalyze"),
            Self::ReopenFinding { id } => format!("/api/findings/{id}/reopen"),
            Self::RereadOutput { item, output } => {
                format!("/api/items/{item}/outputs/{output}/reread")
            }
            Self::Item { id, verb } => format!("/api/items/{id}/{}", verb.word()),
            Self::Action(action) => action.sample(),
            Self::Limit => "/api/limit".to_owned(),
        }
    }
}

/// One path per write the server knows: every [`WritePath`] kind, every [`ItemVerb`] and every [`ActionPath`]. The
/// guard's list of write paths must hold each of them.
#[must_use]
pub fn route_samples() -> Vec<String> {
    let mut paths = Vec::new();
    for kind in WritePath::KINDS {
        match kind {
            WritePath::Item { id, .. } => paths.extend(
                ItemVerb::ALL
                    .into_iter()
                    .map(|verb| WritePath::Item { id, verb }),
            ),
            WritePath::Action(_) => {
                paths.extend(ActionPath::ALL.into_iter().map(WritePath::Action));
            }
            WritePath::Add
            | WritePath::Analyze
            | WritePath::Cancel
            | WritePath::Groom
            | WritePath::Go
            | WritePath::Order
            | WritePath::Limit
            | WritePath::Edit { .. }
            | WritePath::Depend { .. }
            | WritePath::Undepend { .. }
            | WritePath::Block { .. }
            | WritePath::CancelTask { .. }
            | WritePath::Reanalyze { .. }
            | WritePath::ReopenFinding { .. }
            | WritePath::RereadOutput { .. } => paths.push(kind),
        }
    }
    paths.into_iter().map(WritePath::sample).collect()
}

/// The request headers a write is admitted by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteHeaders<'a> {
    /// `Origin`.
    pub origin: Option<&'a str>,
    /// `Sec-Fetch-Site`.
    pub fetch_site: Option<&'a str>,
    /// `Content-Type`.
    pub content_type: Option<&'a str>,
    /// [`TOKEN_HEADER`].
    pub token: Option<&'a str>,
    /// The tailnet name the request came through ([`super::dash::Reach::Tailnet`]), or `None` when it came straight to
    /// loopback.
    pub tailnet: Option<&'a str>,
    /// [`DESPITE_PAUSE_HEADER`] was sent: the user confirmed starting despite a dispatch pause.
    pub despite_pause: bool,
}

/// A refused or failed write: its HTTP status and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// The HTTP status.
    pub status: u16,
    /// Why.
    pub message: String,
}

impl Refused {
    fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

/// Admits a write by its headers (the `Host` header was checked by the route): the origin, the fetch site, the content
/// type, then the token. Pure.
///
/// # Errors
///
/// A [`Refused`] with 403 for a foreign origin or fetch site and a missing or wrong token, 415 for another content type.
pub fn admit(headers: &WriteHeaders<'_>, port: u16, token: &Token) -> Result<(), Refused> {
    if let Some(origin) = headers.origin {
        let own = headers.tailnet.map_or_else(
            || {
                vec![
                    format!("http://127.0.0.1:{port}"),
                    format!("http://localhost:{port}"),
                ]
            },
            |host| vec![format!("https://{host}")],
        );
        if !own.iter().any(|own| own == origin) {
            return Err(Refused::new(
                403,
                "the Origin is not the address this request came to: writes come only from the dashboard page",
            ));
        }
    }
    if let Some(site) = headers.fetch_site
        && !matches!(site, "same-origin" | "none")
    {
        return Err(Refused::new(
            403,
            "a cross-site request (Sec-Fetch-Site) cannot write",
        ));
    }
    let json = headers.content_type.is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    });
    if !json {
        return Err(Refused::new(
            415,
            "a write takes Content-Type: application/json",
        ));
    }
    if !headers.token.is_some_and(|sent| token.matches(sent)) {
        let message = headers.tailnet.map_or_else(
            || "a write needs the page's token (X-Headwork-Token): open the page with `headwork dash --open`".to_owned(),
            |name| {
                let port_flag = if port == super::dash::DEFAULT_PORT {
                    String::new()
                } else {
                    format!(" --port {port}")
                };
                format!(
                    "a write needs the dashboard's token (X-Headwork-Token); it may have been rotated or its file lost: \
                     on the PC run `headwork dash{port_flag} --tailnet {name}` and open the address it prints"
                )
            },
        );
        return Err(Refused::new(403, message));
    }
    Ok(())
}

/// Reads a body of at most [`BODY_MAX`] bytes.
///
/// # Errors
///
/// A [`Refused`] with 413 for a longer body, 400 when it cannot be read.
pub fn read_body(reader: impl Read) -> Result<Vec<u8>, Refused> {
    let mut body = Vec::new();
    let limit = u64::try_from(BODY_MAX)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    reader
        .take(limit)
        .read_to_end(&mut body)
        .map_err(|error| Refused::new(400, format!("reading the body: {error}")))?;
    if body.len() > BODY_MAX {
        return Err(Refused::new(
            413,
            format!("a write body is at most {BODY_MAX} bytes"),
        ));
    }
    Ok(body)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddBody {
    project: String,
    text: String,
    #[serde(default)]
    notes: Vec<String>,
    section: Option<String>,
    kind: Option<String>,
    model: Option<String>,
    review: Option<u8>,
    close: Option<String>,
    merge: Option<String>,
    migration: Option<bool>,
    scene: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroomBody {
    project: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalyzeBody {
    ids: Vec<i64>,
    note: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelBody {
    ids: Vec<i64>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReanalyzeBody {
    note: Option<String>,
    #[serde(default)]
    answers: Vec<AnswerBody>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerBody {
    n: u32,
    answer: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyBody {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartDepsBody {
    #[serde(default)]
    ids: Option<Vec<i64>>,
}

#[derive(Debug, Default)]
enum Patch<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Patch<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(deserializer)?.map_or(Self::Clear, Self::Set))
    }
}

impl<T> Patch<T> {
    #[expect(
        clippy::option_option,
        reason = "BacklogEdit's own shape: absent stays, `Some(None)` clears"
    )]
    fn into_edit<U>(self, set: impl FnOnce(T) -> U) -> Option<Option<U>> {
        match self {
            Self::Keep => None,
            Self::Clear => Some(None),
            Self::Set(value) => Some(Some(set(value))),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditBody {
    text: Option<String>,
    title: Option<String>,
    project: Option<String>,
    #[serde(default)]
    section: Patch<String>,
    owner: Option<BacklogOwner>,
    #[serde(default)]
    not_before: Patch<BacklogDate>,
    #[serde(default)]
    due: Patch<BacklogDate>,
    append: Option<String>,
    #[serde(default)]
    parent: Patch<i64>,
    go: Option<bool>,
    integration: Option<bool>,
    brief: Option<String>,
    task_kind: Option<String>,
    model: Option<Model>,
    review: Option<u8>,
    merge: Option<MergeMode>,
    close: Option<CloseMode>,
    effort: Option<Effort>,
    migration: Option<bool>,
    scene: Option<String>,
    allow_ask: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DependBody {
    on: Vec<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UndependBody {
    on: i64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockBody {
    reason: BlockReason,
    note: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoBody {
    ids: Vec<i64>,
    on: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitBody {
    column: String,
    max: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderBody {
    id: i64,
    before: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReopenBody {
    #[serde(default)]
    note: Option<String>,
}

/// A write, its body read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteAction {
    /// Add an idea.
    Add {
        /// The project.
        project: String,
        /// The text.
        text: String,
        /// Note lines.
        notes: Vec<String>,
        /// A subheading.
        section: Option<String>,
        /// The flags the user chose, stored as the item's plan; a flag left out is the flag table's.
        plan: ItemPlan,
    },
    /// Analyze items.
    Analyze {
        /// The items.
        ids: Vec<i64>,
        /// The user's note.
        note: Option<String>,
    },
    /// Cancel items.
    Cancel {
        /// The items.
        ids: Vec<i64>,
        /// The user's reason.
        reason: Option<String>,
    },
    /// Add a groom ticket in `project` and start its explorer.
    Groom {
        /// The project.
        project: String,
    },
    /// Drop a task, whatever it works on, and close it.
    CancelTask {
        /// The task.
        id: i64,
    },
    /// Analyze one item again; `note` holds the user's note and answers as one line.
    Reanalyze {
        /// The item.
        id: i64,
        /// The note and answers.
        note: Option<String>,
    },
    /// Reopen one review finding; `note` is the user's optional note.
    ReopenFinding {
        /// The finding.
        id: i64,
        /// The user's note.
        note: Option<String>,
    },
    /// Store the text of the file an output of an item names again.
    RereadOutput {
        /// The item.
        item: i64,
        /// The output.
        output: i64,
    },
    /// Change an item's fields.
    Edit {
        /// The item.
        id: i64,
        /// The change.
        edit: Box<BacklogEdit>,
        /// The allowed commands to set, replacing the earlier ones; none leaves them.
        allow_ask: Option<Vec<String>>,
    },
    /// Make an item depend on others.
    Depend {
        /// The item.
        id: i64,
        /// The dependencies.
        on: Vec<i64>,
    },
    /// Remove one dependency of an item.
    Undepend {
        /// The item.
        id: i64,
        /// The dependency.
        on: i64,
    },
    /// Block an item for a decision or an event.
    Block {
        /// The item.
        id: i64,
        /// Decision or event.
        reason: BlockReason,
        /// Why.
        note: String,
    },
    /// Set or clear the go of several items.
    Go {
        /// The items.
        ids: Vec<i64>,
        /// The flag.
        on: bool,
    },
    /// Put an item before another, or last.
    Order {
        /// The item.
        id: i64,
        /// The item it goes before; last when absent.
        before: Option<i64>,
    },
    /// Start the dependencies of an item (`ids` absent: the whole frontier minus the paused and the held).
    StartDeps {
        /// The item that waits.
        id: i64,
        /// The dependencies the user chose.
        ids: Option<Vec<i64>>,
    },
    /// One item, no body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
    /// A task or machine action.
    Action(Action),
    /// Set the WIP limit of a column, or clear it when `max` is absent.
    Limit {
        /// The column.
        column: ColumnKey,
        /// The new limit; `None` removes it.
        max: Option<NonZeroU32>,
    },
}

impl WriteAction {
    /// Whether the write starts work a dispatch pause refuses: an analyzer, or the task of a started, retried or unblocked
    /// item. Pure.
    #[must_use]
    pub const fn starts_work(&self) -> bool {
        matches!(
            self,
            Self::Analyze { .. }
                | Self::StartDeps { .. }
                | Self::Groom { .. }
                | Self::Reanalyze { .. }
                | Self::Item {
                    verb: ItemVerb::Start
                        | ItemVerb::StartNow
                        | ItemVerb::Unblock
                        | ItemVerb::Retry,
                    ..
                }
        )
    }

    /// Whether the write may spawn a task (an analyzer, or the task of a started or unblocked item) or close one (a
    /// cancelled task), so it acts outside the store and is refused over a sandbox home. Pure.
    #[must_use]
    pub const fn spawns(&self) -> bool {
        match self {
            Self::Analyze { .. }
            | Self::StartDeps { .. }
            | Self::Groom { .. }
            | Self::Reanalyze { .. }
            | Self::CancelTask { .. }
            | Self::Item {
                verb: ItemVerb::Start | ItemVerb::StartNow | ItemVerb::Unblock | ItemVerb::Retry,
                ..
            }
            | Self::Action(_) => true,
            Self::Add { .. }
            | Self::Cancel { .. }
            | Self::Edit { .. }
            | Self::Depend { .. }
            | Self::Undepend { .. }
            | Self::Block { .. }
            | Self::Go { .. }
            | Self::Order { .. }
            | Self::Limit { .. }
            | Self::ReopenFinding { .. }
            | Self::RereadOutput { .. }
            | Self::Item {
                verb:
                    ItemVerb::Later
                    | ItemVerb::Reopen
                    | ItemVerb::DropCancelledDeps
                    | ItemVerb::Read
                    | ItemVerb::Unread
                    | ItemVerb::StartDeps,
                ..
            } => false,
        }
    }

    /// The write `path` asks for with `body` (JSON; empty for a body-less verb). Pure.
    ///
    /// # Errors
    ///
    /// A [`Refused`] with 400 for a body that does not parse, has unknown fields, or passes a limit.
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per route, each a parse and its limits"
    )]
    pub fn parse(path: WritePath, body: &[u8]) -> Result<Self, Refused> {
        let body = if body.iter().all(u8::is_ascii_whitespace) {
            b"{}".as_slice()
        } else {
            body
        };
        if body.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Refused::new(400, "the body is a JSON object"));
        }
        let bad = |error: serde_json::Error| Refused::new(400, format!("the body: {error}"));
        match path {
            WritePath::Add => {
                let add: AddBody = serde_json::from_slice(body).map_err(bad)?;
                if add.notes.len() > NOTES_MAX {
                    return Err(Refused::new(400, format!("at most {NOTES_MAX} note lines")));
                }
                for line in add.notes.iter().chain(std::iter::once(&add.text)) {
                    limit(line)?;
                }
                let plan = plan_of(&add)?;
                Ok(Self::Add {
                    project: add.project,
                    text: add.text,
                    notes: add.notes,
                    section: add.section,
                    plan,
                })
            }
            WritePath::Analyze => {
                let analyze: AnalyzeBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Analyze {
                    ids: ids(analyze.ids)?,
                    note: words(analyze.note)?,
                })
            }
            WritePath::Cancel => {
                let cancel: CancelBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Cancel {
                    ids: ids(cancel.ids)?,
                    reason: words(cancel.reason)?,
                })
            }
            WritePath::Groom => {
                let groom: GroomBody = serde_json::from_slice(body).map_err(bad)?;
                limit(&groom.project)?;
                Ok(Self::Groom {
                    project: groom.project,
                })
            }
            WritePath::Go => {
                let go: GoBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Go {
                    ids: ids(go.ids)?,
                    on: go.on,
                })
            }
            WritePath::Limit => {
                let limit: LimitBody = serde_json::from_slice(body).map_err(bad)?;
                let column = limit
                    .column
                    .parse::<ColumnKey>()
                    .map_err(|error| Refused::new(400, error.to_string()))?;
                let max = match limit.max {
                    serde_json::Value::Null => None,
                    serde_json::Value::Number(number) => Some(
                        number
                            .as_u64()
                            .and_then(|max| u32::try_from(max).ok())
                            .and_then(NonZeroU32::new)
                            .ok_or_else(|| {
                                Refused::new(400, "the limit is a whole number of 1 or more")
                            })?,
                    ),
                    serde_json::Value::Bool(_)
                    | serde_json::Value::String(_)
                    | serde_json::Value::Array(_)
                    | serde_json::Value::Object(_) => {
                        return Err(Refused::new(
                            400,
                            "the limit is a whole number of 1 or more, or null",
                        ));
                    }
                };
                Ok(Self::Limit { column, max })
            }
            WritePath::Order => {
                let order: OrderBody = serde_json::from_slice(body).map_err(bad)?;
                if order.id <= 0 || order.before.is_some_and(|before| before <= 0) {
                    return Err(Refused::new(400, "item ids are positive"));
                }
                Ok(Self::Order {
                    id: order.id,
                    before: order.before,
                })
            }
            WritePath::Edit { id } => {
                let edit: EditBody = serde_json::from_slice(body).map_err(bad)?;
                let allow_ask = edit.allow_ask.clone();
                for command in allow_ask.iter().flatten() {
                    limit(command)?;
                }
                Ok(Self::Edit {
                    id,
                    edit: Box::new(edit.into_edit()?),
                    allow_ask,
                })
            }
            WritePath::Depend { id } => {
                let depend: DependBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Depend {
                    id,
                    on: ids(depend.on)?,
                })
            }
            WritePath::Undepend { id } => {
                let undepend: UndependBody = serde_json::from_slice(body).map_err(bad)?;
                if undepend.on <= 0 {
                    return Err(Refused::new(400, "item ids are positive"));
                }
                Ok(Self::Undepend {
                    id,
                    on: undepend.on,
                })
            }
            WritePath::Block { id } => {
                let block: BlockBody = serde_json::from_slice(body).map_err(bad)?;
                if !matches!(block.reason, BlockReason::Decision | BlockReason::Event) {
                    return Err(Refused::new(400, "a block is for a decision or an event"));
                }
                let note = words(Some(block.note))?
                    .ok_or_else(|| Refused::new(400, "a block needs a note"))?;
                Ok(Self::Block {
                    id,
                    reason: block.reason,
                    note,
                })
            }
            WritePath::Reanalyze { id } => {
                let again: ReanalyzeBody = serde_json::from_slice(body).map_err(bad)?;
                if again.answers.len() > ANSWERS_MAX {
                    return Err(Refused::new(400, format!("at most {ANSWERS_MAX} answers")));
                }
                let mut parts: Vec<String> = words(again.note)?.into_iter().collect();
                for answer in again.answers {
                    limit(&answer.answer)?;
                    let text = one_line(&answer.answer);
                    if !text.is_empty() {
                        parts.push(format!("Answer {}: {text}", answer.n));
                    }
                }
                Ok(Self::Reanalyze {
                    id,
                    note: (!parts.is_empty()).then(|| parts.join("; ")),
                })
            }
            WritePath::ReopenFinding { id } => {
                let reopen: ReopenBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::ReopenFinding {
                    id,
                    note: words(reopen.note)?,
                })
            }
            WritePath::CancelTask { id } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::CancelTask { id })
            }
            WritePath::RereadOutput { item, output } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::RereadOutput { item, output })
            }
            WritePath::Item {
                id,
                verb: ItemVerb::StartDeps,
            } => {
                let chosen: StartDepsBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::StartDeps {
                    id,
                    ids: chosen.ids.map(ids).transpose()?,
                })
            }
            WritePath::Item { id, verb } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Item { id, verb })
            }
            WritePath::Action(path) => {
                let words = |text| words(text).map_err(|refused| BadBody(refused.message));
                Action::parse(path, body, words)
                    .map(Self::Action)
                    .map_err(|bad| Refused::new(400, bad.0))
            }
        }
    }

    /// The action's name in the [`EVENT_DASH_WRITE`] event.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::Analyze { .. } => "analyze",
            Self::Cancel { .. } => "cancel",
            Self::Groom { .. } => "groom-ticket",
            Self::Edit { .. } => "edit",
            Self::Depend { .. } => "depend",
            Self::Undepend { .. } => "undepend",
            Self::Block { .. } => "block",
            Self::Go { .. } => "go",
            Self::Order { .. } => "order",
            Self::Limit { .. } => "limit",
            Self::CancelTask { .. } => "cancel-task",
            Self::Reanalyze { .. } => "reanalyze",
            Self::ReopenFinding { .. } => "reopen-finding",
            Self::RereadOutput { .. } => "reread-output",
            Self::StartDeps { .. } => ItemVerb::StartDeps.word(),
            Self::Item { verb, .. } => verb.word(),
            Self::Action(action) => action.name(),
        }
    }

    /// The task the write names, for its event.
    #[must_use]
    pub const fn task(&self) -> Option<i64> {
        match self {
            Self::CancelTask { id } => Some(*id),
            Self::Action(action) => action.task(),
            Self::Add { .. }
            | Self::Analyze { .. }
            | Self::Cancel { .. }
            | Self::Groom { .. }
            | Self::Go { .. }
            | Self::Order { .. }
            | Self::Limit { .. }
            | Self::Edit { .. }
            | Self::Depend { .. }
            | Self::Undepend { .. }
            | Self::Block { .. }
            | Self::Reanalyze { .. }
            | Self::ReopenFinding { .. }
            | Self::RereadOutput { .. }
            | Self::StartDeps { .. }
            | Self::Item { .. } => None,
        }
    }

    fn items(&self) -> Vec<i64> {
        match self {
            Self::Add { .. }
            | Self::Groom { .. }
            | Self::ReopenFinding { .. }
            | Self::CancelTask { .. }
            | Self::Limit { .. }
            | Self::Action(_) => Vec::new(),
            Self::Analyze { ids, .. } | Self::Cancel { ids, .. } | Self::Go { ids, .. } => {
                ids.clone()
            }
            Self::StartDeps { id, ids } => std::iter::once(*id)
                .chain(ids.iter().flatten().copied())
                .collect(),
            Self::Reanalyze { id, .. }
            | Self::Item { id, .. }
            | Self::Edit { id, .. }
            | Self::Depend { id, .. }
            | Self::Undepend { id, .. }
            | Self::Block { id, .. } => vec![*id],
            Self::Order { id, before } => std::iter::once(*id).chain(*before).collect(),
            Self::RereadOutput { item, .. } => vec![*item],
        }
    }
}

impl EditBody {
    fn into_edit(self) -> Result<BacklogEdit, Refused> {
        for text in [
            &self.text,
            &self.title,
            &self.project,
            &self.append,
            &self.brief,
            &self.task_kind,
        ]
        .into_iter()
        .flatten()
        {
            limit(text)?;
        }
        if let Patch::Set(section) = &self.section {
            limit(section)?;
        }
        if self.review.is_some_and(|review| review > 3) {
            return Err(Refused::new(400, "the review level is 0 to 3"));
        }
        if matches!(self.parent, Patch::Set(parent) if parent <= 0) {
            return Err(Refused::new(400, "item ids are positive"));
        }
        let scene = self
            .scene
            .as_deref()
            .map(|scene| check_scene(scene).map(str::to_owned))
            .transpose()
            .map_err(|error| Refused::new(400, error.to_string()))?;
        Ok(BacklogEdit {
            text: self.text,
            title: self.title,
            project: self.project,
            section: self
                .section
                .into_edit(|section| section.trim().to_owned())
                .map(|section| section.filter(|section| !section.is_empty())),
            owner: self.owner,
            not_before: self.not_before.into_edit(|date| date),
            due: self.due.into_edit(|date| date),
            append: self.append,
            added: None,
            plan: ItemPlan {
                brief: self.brief,
                task_kind: self.task_kind,
                model: self.model.map(|model| model.as_str().to_owned()),
                review: self.review,
                merge: self.merge,
                close: self.close,
                effort: self.effort,
                migration: self.migration,
                scene,
            },
            go: self.go,
            parent: self.parent.into_edit(|parent| parent),
            integration: self.integration,
        })
    }
}

/// A flag field's word, trimmed; none when it is absent or blank.
fn word(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str)
        .map(str::trim)
        .filter(|word| !word.is_empty())
}

/// The plan a new ticket's flag fields name: each field checked against its vocabulary, a field left out unset.
fn plan_of(add: &AddBody) -> Result<ItemPlan, Refused> {
    let bad =
        |what: &str, error: &dyn std::fmt::Display| Refused::new(400, format!("{what}: {error}"));
    let kind = add
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty());
    if let Some(kind) = kind
        && (kind.len() > 32
            || !kind.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
            }))
    {
        return Err(Refused::new(400, "kind is a lowercase word"));
    }
    let model = word(add.model.as_ref())
        .map(|text| text.parse::<Model>().map_err(|error| bad("model", &error)))
        .transpose()?;
    if add.review.is_some_and(|level| level > 3) {
        return Err(Refused::new(400, "review is a level from 0 to 3"));
    }
    let close = word(add.close.as_ref())
        .map(|text| {
            text.parse::<CloseMode>()
                .map_err(|error| bad("close", &error))
        })
        .transpose()?;
    let merge = word(add.merge.as_ref())
        .map(|text| {
            text.parse::<MergeMode>()
                .map_err(|error| bad("merge", &error))
        })
        .transpose()?;
    let scene = add
        .scene
        .as_deref()
        .map(parse_scene)
        .transpose()
        .map_err(|error| Refused::new(400, error.to_string()))?
        .flatten();
    Ok(ItemPlan {
        brief: None,
        task_kind: kind.map(str::to_owned),
        model: model.map(|model| model.to_string()),
        review: add.review,
        merge,
        close,
        effort: None,
        migration: add.migration,
        scene,
    })
}

fn limit(text: &str) -> Result<(), Refused> {
    if text.chars().count() > NOTE_MAX {
        return Err(Refused::new(
            400,
            format!("a text is at most {NOTE_MAX} characters"),
        ));
    }
    Ok(())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn words(text: Option<String>) -> Result<Option<String>, Refused> {
    let Some(text) = text else {
        return Ok(None);
    };
    limit(&text)?;
    let line = one_line(&text);
    Ok((!line.is_empty()).then_some(line))
}

fn ids(ids: Vec<i64>) -> Result<Vec<i64>, Refused> {
    if ids.is_empty() || ids.len() > IDS_MAX {
        return Err(Refused::new(
            400,
            format!("between 1 and {IDS_MAX} item ids"),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in &ids {
        if *id <= 0 || !seen.insert(*id) {
            return Err(Refused::new(
                400,
                format!("item id {id} is not a positive id given once"),
            ));
        }
    }
    Ok(ids)
}

/// One item's outcome in a write over several items.
#[derive(Debug, Clone, Serialize)]
pub struct ItemOutcome {
    /// The item.
    pub item: i64,
    /// The change, when it was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// Why not, when it was refused or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    /// The status of that refusal or failure ([`failure_status`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// What a write answers: its HTTP status and its JSON body.
///
/// The status is 200 done; 409 refused by the guard or an op; 500 when the store, the disk, the config, the terminal host
/// or another adapter failed under it, a spawn failed, the pane of the write's own task could not be opened, or a task
/// was spawned and not linked; 503 while another write holds the lock. A failure of another task the queue pump touched
/// is a `warning`, not a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: serde_json::Value,
}

/// Runs `action` through the backlog ops, or the task and machine ops of [`dash_actions`].
///
/// Logs [`EVENT_DASH_WRITE`] as `env.actor`: the user on the dashboard, the console for the console's tools. `detach` starts
/// a park or a resume.
///
/// A write over several items answers 200 when at least one was done; each item's own refusal is in its outcome and the
/// event lists the refused ids.
#[must_use]
pub fn run(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    detach: &dyn Detach,
    action: &WriteAction,
) -> WriteAnswer {
    let (status, mut body) = match act(store, env, git, detach, action) {
        Ok(answer) => (answer.status, answer.body),
        Err(error) => (
            failure_status(&error),
            serde_json::json!({ "error": format!("{error:#}") }),
        ),
    };
    if status >= 400 && body.get("error").is_none() {
        let why = refusals_of(&body);
        if !why.is_empty() {
            body["error"] = serde_json::Value::String(why);
        }
    }
    if status < 400 && action.spawns() {
        super::tick_wake::nudge(env.home.root());
    }
    let mut event = serde_json::json!({
        "action": action.name(),
        "items": action.items(),
        "status": status,
    });
    if let Some(task) = action.task() {
        event["task"] = serde_json::json!(task);
    }
    for key in ["error", "warning"] {
        if let Some(text) = body.get(key) {
            event[key] = text.clone();
        }
    }
    let refused: Vec<serde_json::Value> = body
        .get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|result| result.get("refused").is_some())
        .filter_map(|result| result.get("item").cloned())
        .collect();
    if !refused.is_empty() {
        event["refused"] = serde_json::Value::Array(refused);
    }
    let task = action
        .task()
        .map(TaskId)
        .filter(|task| store.task(*task).is_ok());
    if let Err(error) = store.append_event(env.actor, task, None, EVENT_DASH_WRITE, &event) {
        body["audit_failed"] = serde_json::Value::String(error.to_string());
    }
    WriteAnswer { status, body }
}

/// The refusals of a write over several items, one text: `#3: why; #4: why`. Empty when no item was refused.
fn refusals_of(body: &serde_json::Value) -> String {
    body.get("results")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|result| {
            let item = result.get("item")?.as_i64()?;
            let why = result.get("refused")?.as_str()?;
            Some(format!("#{item}: {why}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The status of a failed op: the first cause in `error`'s chain that is classified decides.
///
/// A [`Refusal`] is the op declining the caller's request, answered by its kind. A [`StoreError`] is a refusal (409) or
/// broken data or infrastructure (500), each variant named, so a new store variant needs a decision: that part fails
/// safe. An I/O, JSON, TOML or config error, or an error of an adapter (terminal host, process, git host, notes, trust,
/// worktree, gate, release, timed run), is 500. An error with no classified cause is 500: a refusal the ops raise must be
/// a [`Refusal`], so an error of no known type is a fault, never a guess from its text.
#[must_use]
pub fn failure_status(error: &anyhow::Error) -> u16 {
    error.chain().find_map(cause_status).unwrap_or(500)
}

fn cause_status(cause: &(dyn std::error::Error + 'static)) -> Option<u16> {
    if let Some(refusal) = cause.downcast_ref::<Refusal>() {
        return Some(refusal.kind().status());
    }
    if let Some(store) = cause.downcast_ref::<StoreError>() {
        return Some(store_status(store));
    }
    let broken = cause.is::<std::io::Error>()
        || cause.is::<serde_json::Error>()
        || cause.is::<ConfigError>()
        || cause.is::<HostError>()
        || cause.is::<ProcError>()
        || cause.is::<GitHostError>()
        || cause.is::<NotesError>()
        || cause.is::<TrustError>()
        || cause.is::<WorktreeError>()
        || cause.is::<GateError>()
        || cause.is::<ReleaseError>()
        || cause.is::<TimedError>()
        || cause.is::<toml::de::Error>();
    broken.then_some(500)
}

/// 409 for a refusal of the caller's request, 500 for broken data or infrastructure.
const fn store_status(error: &StoreError) -> u16 {
    match error {
        StoreError::Refused { .. }
        | StoreError::NotAdmitted(_)
        | StoreError::UnknownTask(_)
        | StoreError::UnknownBacklogItem(_)
        | StoreError::BacklogRefused { .. }
        | StoreError::BacklogAddRefused(_)
        | StoreError::ParkRefused(_)
        | StoreError::NotQueued(_)
        | StoreError::NameTaken(_)
        | StoreError::UnknownRule(_)
        | StoreError::NotALead { .. }
        | StoreError::NoEpicBranch(_)
        | StoreError::NoTaskBase(_)
        | StoreError::UnknownOutput(_)
        | StoreError::OutputRefused(_)
        | StoreError::InvalidBacklogItem(_) => 409,
        StoreError::Sqlite(_)
        | StoreError::SchemaTooNew { .. }
        | StoreError::SchemaBehind { .. }
        | StoreError::DanglingRows { .. }
        | StoreError::UnknownWord(_)
        | StoreError::BadRow { .. }
        | StoreError::BadName(_)
        | StoreError::OutOfRange(_)
        | StoreError::BadShape(_)
        | StoreError::BadNode(_)
        | StoreError::BadBacklogRow { .. }
        | StoreError::BadBacklogDate(_)
        | StoreError::Json(_) => 500,
    }
}

#[expect(clippy::too_many_lines, reason = "one arm per route")]
fn act(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    detach: &dyn Detach,
    action: &WriteAction,
) -> Result<WriteAnswer> {
    if action.spawns() {
        super::sandbox::refuse_outside(env.home, &format!("the dashboard's {}", action.name()))?;
    }
    if action.starts_work() {
        super::dispatch::refuse_while_paused(store)?;
    }
    match action {
        WriteAction::Add {
            project,
            text,
            notes,
            section,
            plan,
        } => {
            let request = AddRequest {
                project: project.clone(),
                text: text.clone(),
                title: None,
                section: section.clone(),
                owner: None,
                not_before: None,
                due: None,
                notes: notes.clone(),
                shape: ItemShape {
                    plan: plan.clone(),
                    ..ItemShape::default()
                },
            };
            done(&backlog::add(store, env, &request)?)
        }
        WriteAction::Groom { project } => changed(&super::groom::start(store, env, git, project)?),
        WriteAction::Analyze { ids, note } => {
            analyzed(&backlog::analyze(store, env, git, ids, note.as_deref())?)
        }
        WriteAction::Reanalyze { id, note } => {
            analyzed(&backlog::analyze(store, env, git, &[*id], note.as_deref())?)
        }
        WriteAction::Cancel { ids, reason } => {
            let outcomes: Vec<ItemOutcome> = ids
                .iter()
                .map(
                    |&id| match backlog::cancel(store, env, id, reason.as_deref()) {
                        Ok(change) => ItemOutcome {
                            item: id,
                            change: Some(change),
                            refused: None,
                            status: None,
                        },
                        Err(error) => ItemOutcome {
                            item: id,
                            change: None,
                            refused: Some(format!("{error:#}")),
                            status: Some(failure_status(&error)),
                        },
                    },
                )
                .collect();
            cancelled(&outcomes)
        }
        WriteAction::Edit {
            id,
            edit,
            allow_ask,
        } => changed(&backlog::edit_with_allow_ask(
            store,
            env,
            *id,
            edit,
            allow_ask.as_deref(),
        )?),
        WriteAction::Depend { id, on } => changed(&backlog::depend(store, env, *id, on)?),
        WriteAction::Undepend { id, on } => changed(&backlog::undepend(store, env, *id, *on)?),
        WriteAction::Block { id, reason, note } => {
            changed(&backlog::block(store, env, None, *id, *reason, Some(note))?)
        }
        WriteAction::Order { id, before } => changed(&backlog::order(store, env, *id, *before)?),
        WriteAction::Limit { column, max } => {
            let kept = match max {
                Some(max) => {
                    store.set_column_limit(*column, *max, Actor::User)?;
                    true
                }
                None => store.clear_column_limit(*column, Actor::User)?,
            };
            done(&serde_json::json!({
                "column": column.key(),
                "max": max.map(NonZeroU32::get),
                "changed": kept,
            }))
        }
        WriteAction::Go { ids, on } => {
            let outcomes: Vec<ItemOutcome> = ids
                .iter()
                .map(|&id| {
                    let edit = BacklogEdit {
                        go: Some(*on),
                        ..BacklogEdit::default()
                    };
                    match backlog::edit(store, env, id, &edit) {
                        Ok(change) => ItemOutcome {
                            item: id,
                            change: Some(change),
                            refused: None,
                            status: None,
                        },
                        Err(error) => ItemOutcome {
                            item: id,
                            change: None,
                            refused: Some(format!("{error:#}")),
                            status: Some(failure_status(&error)),
                        },
                    }
                })
                .collect();
            cancelled(&outcomes)
        }
        WriteAction::CancelTask { id } => {
            let report = super::close::drop_and_close(
                store,
                env,
                TaskId(*id),
                "cancelled from the dashboard",
            )?;
            let body = serde_json::json!({
                "task": report.task,
                "state": report.close.state.to_string(),
                "pending": report.close.pending,
                "parts": report.parts,
                "dropped": report.dropped,
            });
            Ok(acted(Acted::of(&body)?.pumped(pump(store, env, git))))
        }
        WriteAction::ReopenFinding { id, note } => {
            let reopened = review_reopen::reopen(store, env, &[*id], note.as_deref())?;
            done(&reopened)
        }
        WriteAction::RereadOutput { item, output } => done(&output_view::reread(
            store,
            env,
            &output_view::NotesRoots::of(env.home),
            *item,
            *output,
        )?),
        WriteAction::StartDeps { id, ids } => {
            let results = backlog::start_deps(store, env, git, *id, ids.as_deref())?;
            started_deps(&results)
        }
        WriteAction::Item { id, verb } => {
            let id = *id;
            let change = match verb {
                ItemVerb::Start => backlog::start_or_approve(store, env, git, id)?,
                ItemVerb::StartNow => backlog::start_now(store, env, git, id)?,
                ItemVerb::Later => backlog::later(store, env, id)?,
                ItemVerb::Unblock => backlog::unblock(store, env, git, id)?,
                ItemVerb::Reopen => backlog::reopen(store, env, id)?,
                ItemVerb::DropCancelledDeps => drop_cancelled_dependencies(store, env, id)?,
                ItemVerb::Retry => return retried(&resume_backlog::retry(store, env, git, id)?),
                ItemVerb::Read | ItemVerb::Unread => return mark_results(store, env, id, *verb),
                ItemVerb::StartDeps => {
                    return Err(Refusal::bad_input("start-deps takes its own action").into());
                }
            };
            changed(&change)
        }
        WriteAction::Action(action) => {
            Ok(acted(dash_actions::act(store, env, git, detach, action)?))
        }
    }
}

/// A task or machine action's answer: 200 with its warnings, 500 with the problems after it ran.
fn acted(acted: Acted) -> WriteAnswer {
    Aftermath {
        problems: acted.problems,
        warnings: acted.warnings,
    }
    .answer(acted.body, 200)
}

/// Marks the results of `id` read or unread as the user, with no change of status to export.
fn mark_results(store: &mut Store, env: &Env<'_>, id: i64, verb: ItemVerb) -> Result<WriteAnswer> {
    if verb == ItemVerb::Read {
        let marked = unread::read(store, env.actor, unread::ReadTarget::Item(id))?;
        return done(&serde_json::json!({ "item": id, "marked": marked }));
    }
    let item = unread::unread(store, env.actor, id)?;
    done(&serde_json::json!({ "item": id, "change": item.line() }))
}

/// Removes every cancelled dependency of `id`, an item blocked `dep_cancelled`.
fn drop_cancelled_dependencies(store: &mut Store, env: &Env<'_>, id: i64) -> Result<Change> {
    let item = store.backlog_item(id)?;
    if item.draft.status.block().map(|block| block.reason) != Some(BlockReason::DepCancelled) {
        return Err(Refusal::wrong_state(format!(
            "#{id} is not blocked for a cancelled dependency"
        ))
        .into());
    }
    let mut last = None;
    for dep in item.deps {
        if store.backlog_item(dep)?.draft.status.kind() == ItemStatus::Cancelled {
            last = Some(backlog::undepend(store, env, id, dep)?);
        }
    }
    last.ok_or_else(|| Refusal::wrong_state(format!("#{id} has no cancelled dependency")).into())
}

/// A cancel answers 500 when an item failed with 500, else 200 when one was cancelled, else 409.
fn cancelled(outcomes: &[ItemOutcome]) -> Result<WriteAnswer> {
    let status = if outcomes.iter().any(|outcome| outcome.status == Some(500)) {
        500
    } else if outcomes.iter().any(|outcome| outcome.change.is_some()) {
        200
    } else {
        409
    };
    Ok(WriteAnswer {
        status,
        body: results(outcomes)?,
    })
}

/// What went wrong after a write moved its items: problems answer 500, warnings ride along a 200.
#[derive(Debug, Default)]
struct Aftermath {
    problems: Vec<String>,
    warnings: Vec<String>,
}

impl Aftermath {
    /// Sorts the panes the queue pump could not open: one of `own`, the write's own tasks, is a problem; another queued
    /// task's is a warning.
    fn pumped(&mut self, queue: &[Pumped], own: &[&str]) {
        for pumped in queue {
            let Outcome::Failed { error } = &pumped.outcome else {
                continue;
            };
            if own.contains(&pumped.name.as_str()) {
                self.problems.push(format!(
                    "{}: the pane could not be opened: {error}",
                    pumped.name
                ));
            } else {
                self.warnings.push(format!(
                    "{}: queued task's pane could not be opened: {error}",
                    pumped.name
                ));
            }
        }
    }

    /// `body` answered with `status`, the warnings as its `warning`; 500 with the problems as its `error` when there are
    /// any.
    fn answer(self, mut body: serde_json::Value, status: u16) -> WriteAnswer {
        if !self.warnings.is_empty() {
            body["warning"] = serde_json::Value::String(self.warnings.join("; "));
        }
        if self.problems.is_empty() {
            return WriteAnswer { status, body };
        }
        body["error"] = serde_json::Value::String(self.problems.join("; "));
        WriteAnswer { status: 500, body }
    }
}

/// A change that moved its item but whose spawn failed, whose task runs unlinked or whose task's pane could not be opened
/// answers 500 with the change and why. A change with no task of its own (an epic's start, whose pump starts its
/// children) only warns of failed panes.
fn changed(change: &Change) -> Result<WriteAnswer> {
    let mut after = Aftermath::default();
    after.problems.extend(change.spawn_failed.iter().cloned());
    after.warnings.extend(change.wip_over.iter().cloned());
    let own: Vec<&str> = change
        .spawned
        .iter()
        .map(|started| started.task.as_str())
        .collect();
    if let Some(started) = &change.spawned {
        after.problems.extend(started.unlinked.iter().cloned());
        after.pumped(&started.queue, &own);
    }
    after.pumped(&change.queue, &own);
    Ok(after.answer(serde_json::to_value(change)?, 200))
}

/// A retry whose task runs unlinked or whose task's pane could not be opened answers 500; an uncounted respawn and another
/// task's failed pane are warnings.
fn retried(retried: &Retried) -> Result<WriteAnswer> {
    let mut after = Aftermath::default();
    after.problems.extend(retried.unlinked.iter().cloned());
    after.warnings.extend(retried.uncounted.iter().cloned());
    after.pumped(&retried.queue, &[retried.respawned.task.as_str()]);
    Ok(after.answer(serde_json::to_value(retried)?, 200))
}

/// An analysis answers 409 when no analyzer started; 500 when one runs unlinked or the pane of one this write spawned
/// could not be opened; a lost note and another task's failed pane are warnings.
fn analyzed(analyses: &[AnalyzeResult]) -> Result<WriteAnswer> {
    let own: Vec<&str> = analyses
        .iter()
        .filter_map(|result| result.spawned.as_ref())
        .map(|started| started.task.as_str())
        .collect();
    let mut after = Aftermath::default();
    for result in analyses {
        let Some(started) = &result.spawned else {
            continue;
        };
        after.problems.extend(started.unlinked.iter().cloned());
        after.pumped(&started.queue, &own);
        if let Some(why) = &started.note_failed {
            after
                .warnings
                .push(format!("#{}: the note was not added: {why}", result.item));
        }
    }
    let status = if own.is_empty() { 409 } else { 200 };
    Ok(after.answer(results(analyses)?, status))
}

fn started_deps(outcomes: &[backlog::StartDepResult]) -> Result<WriteAnswer> {
    let status = if outcomes.iter().any(|outcome| outcome.started) {
        200
    } else {
        409
    };
    Ok(WriteAnswer {
        status,
        body: results(outcomes)?,
    })
}

fn results(value: &(impl Serialize + ?Sized)) -> Result<serde_json::Value> {
    let mut body = serde_json::Map::new();
    body.insert("results".to_owned(), serde_json::to_value(value)?);
    Ok(serde_json::Value::Object(body))
}

fn done(value: &impl Serialize) -> Result<WriteAnswer> {
    Ok(WriteAnswer {
        status: 200,
        body: serde_json::to_value(value)?,
    })
}

/// What the server needs to run writes: the token, the home folder whose store and config each write opens, and the lock
/// that runs one write at a time.
#[derive(Debug, Clone)]
pub struct Writes {
    token: Arc<RwLock<Token>>,
    home: PathBuf,
    lock: Arc<Mutex<()>>,
}

/// What [`Writes::follow_saved`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    /// The file holds the token already held.
    Same,
    /// The file held another token, which the server now holds.
    Adopted,
    /// The file was missing or held no token, and holds the held token again.
    Restored,
    /// The home folder is gone, so nothing was written: a server never makes the folder again.
    NoHome,
}

/// A write's answer and the write lock it ran under, when it was admitted and ran.
///
/// Its only way out is [`HeldAnswer::respond`], which sends the answer and then releases the lock, so an update's restart
/// (which takes the same lock) never cuts a finished write's response.
#[derive(Debug)]
#[must_use = "a held answer is sent with `respond`"]
pub struct HeldAnswer<'a> {
    answer: WriteAnswer,
    held: Option<MutexGuard<'a, ()>>,
}

impl HeldAnswer<'_> {
    /// The answer.
    #[must_use]
    pub const fn answer(&self) -> &WriteAnswer {
        &self.answer
    }

    /// Whether it holds the write lock: the write was admitted and ran.
    #[must_use]
    pub const fn holds_lock(&self) -> bool {
        self.held.is_some()
    }

    /// Sends the answer through `send`, then releases the write lock, in that order.
    pub fn respond(self, send: impl FnOnce(&WriteAnswer)) {
        send(&self.answer);
        drop(self.held);
    }
}

impl Writes {
    /// The writes of a server with `token` over the home folder `home`.
    #[must_use]
    pub fn new(token: Token, home: PathBuf) -> Self {
        Self {
            token: Arc::new(RwLock::new(token)),
            home,
            lock: Arc::new(Mutex::new(())),
        }
    }

    /// The token writes need now.
    #[must_use]
    pub fn token(&self) -> Token {
        self.token
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Follows the token file of `port`: adopts the token saved there when it differs from the one held (a
    /// [`rotate_token`], or the token kept from an earlier run when this server starts), and saves the held one when the
    /// file is missing or holds no token, so `headwork dash --open`, `--tailnet` and the next start find it. A file that
    /// exists but cannot be read is left alone, so a rotation is never written over; nothing is written either when the
    /// home folder is gone. Returns what it did.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read, or is missing and cannot be written.
    pub fn follow_saved(&self, port: u16) -> Result<Followed> {
        let held = self.token();
        let saved = read_saved(&self.home, port)
            .with_context(|| format!("reading {}", token_file(&self.home, port).display()))?;
        match saved {
            Saved::Holds(saved) if saved == held => Ok(Followed::Same),
            Saved::Holds(saved) => {
                *self.token.write().unwrap_or_else(PoisonError::into_inner) = saved;
                Ok(Followed::Adopted)
            }
            Saved::Missing | Saved::Garbled if !self.home.is_dir() => Ok(Followed::NoHome),
            Saved::Missing | Saved::Garbled => {
                save_token(&self.home, port, &held).map(|()| Followed::Restored)
            }
        }
    }

    /// The home folder.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Whether a write holds the lock now.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn busy(&self) -> bool {
        self.lock.try_lock().is_err()
    }

    /// Waits for the write in flight, if any, and keeps every other write out while the guard lives.
    ///
    /// An update's restart holds it until the process ends.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers a `POST` to `path` and releases the write lock before it returns: for a caller that sends the answer
    /// after, such as a test; the server uses [`Writes::answer_held`], which sends it under the lock.
    #[must_use]
    pub fn answer(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> WriteAnswer {
        self.answer_held(path, headers, port, body).answer
    }

    /// Answers a `POST` to `path`: admits it by `headers`, reads and parses the body, then tries the write lock; while
    /// another write holds it, answers 503 at once and logs nothing. Holding it, opens the home's config and store
    /// writable and runs the write as the user, and returns the answer with the lock still held.
    pub fn answer_held(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> HeldAnswer<'_> {
        let refusal = |refused: Refused| WriteAnswer {
            status: refused.status,
            body: serde_json::json!({ "error": refused.message }),
        };
        let unheld = |answer| HeldAnswer { answer, held: None };
        let action = match admit(headers, port, &self.token())
            .and_then(|()| read_body(body))
            .and_then(|body| WriteAction::parse(path, &body))
        {
            Ok(action) => action,
            Err(refused) => return unheld(refusal(refused)),
        };
        let held = match self.lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return unheld(refusal(Refused::new(
                    503,
                    "another write is running; try again",
                )));
            }
        };
        HeldAnswer {
            answer: self
                .run_admitted(&action, headers.despite_pause)
                .unwrap_or_else(refusal),
            held: Some(held),
        }
    }

    fn run_admitted(
        &self,
        action: &WriteAction,
        despite_pause: bool,
    ) -> Result<WriteAnswer, Refused> {
        let failed = |error: anyhow::Error| Refused::new(500, format!("{error:#}"));
        let home = Home::at(Some(self.home.clone())).map_err(failed)?;
        let config = home.load_config().map_err(failed)?;
        let mut store = home.open_store().map_err(failed)?;
        if despite_pause {
            store.allow_despite_pause();
        }
        let host = super::host_for(&home, &config).map_err(failed)?;
        let exe = std::env::current_exe()
            .context("finding the headwork program")
            .map_err(failed)?;
        let env = Env {
            home: &home,
            config: &config,
            host: host.as_ref(),
            exe: &exe,
            actor: Actor::User,
        };
        let git = super::git_host(&home);
        Ok(run(&mut store, &env, git.as_ref(), &SystemDetach, action))
    }
}

/// Restarts the server for a new build once no write runs.
///
/// It takes the write lock (waiting for the write in flight, whose response was sent under it), then `restart` spawns
/// the replacement and, when it started, `exit` ends this process while the lock is still held, so no later write begins.
/// Returns whether the replacement started.
pub fn restart_when_idle(
    writes: &Writes,
    restart: impl FnOnce() -> bool,
    exit: impl FnOnce(),
) -> bool {
    let held = writes.hold();
    let started = restart();
    if started {
        exit();
    }
    drop(held);
    started
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    const PORT: u16 = 8740;

    fn good(token: &str) -> WriteHeaders<'_> {
        WriteHeaders {
            despite_pause: false,
            origin: Some("http://127.0.0.1:8740"),
            fetch_site: Some("same-origin"),
            content_type: Some("application/json"),
            token: Some(token),
            tailnet: None,
        }
    }

    #[test]
    fn the_lists_of_verbs_and_write_kinds_hold_every_one_once_at_its_ordinal() {
        assert_eq!(ItemVerb::ALL.len(), ItemVerb::COUNT, "every verb is listed");
        for (place, verb) in ItemVerb::ALL.into_iter().enumerate() {
            assert_eq!(verb.ordinal(), place, "{verb:?} stands at its ordinal");
        }
        assert_eq!(
            WritePath::KINDS.len(),
            WritePath::COUNT,
            "every kind is listed"
        );
        for (place, kind) in WritePath::KINDS.into_iter().enumerate() {
            assert_eq!(kind.ordinal(), place, "{kind:?} stands at its ordinal");
        }
    }

    #[test]
    fn a_token_round_trips_as_hex_and_matches_only_itself() {
        let token = Token::random();
        let hex = token.hex();
        assert_eq!(hex.len(), 64, "{hex}");
        assert_eq!(Token::parse(&hex), Some(token.clone()), "round trip");
        assert!(token.matches(&hex), "itself");
        assert!(token.matches(&hex.to_uppercase()), "case does not matter");
        assert!(!Token::random().matches(&hex), "another token");
        assert_ne!(Token::random(), Token::random(), "fresh tokens differ");
        let short: String = hex.chars().skip(1).collect();
        for bad in ["", "abc", &short, &format!("{hex}0"), &"g".repeat(64)] {
            assert!(!token.matches(bad), "{bad:?}");
        }
        assert_eq!(format!("{token:?}"), "Token(..)", "never printed");
    }

    #[test]
    fn the_page_url_carries_the_token_only_in_its_fragment() {
        let token = Token::parse(&"ab".repeat(32)).unwrap();
        assert_eq!(
            page_url(8740, &token),
            format!("http://127.0.0.1:8740/#t={}", "ab".repeat(32)),
            "fragment"
        );
    }

    #[test]
    fn paths_name_the_writes_and_nothing_else() {
        let table = [
            ("/api/items", Some(WritePath::Add)),
            ("/api/items/analyze", Some(WritePath::Analyze)),
            ("/api/items/cancel", Some(WritePath::Cancel)),
            (
                "/api/items/7/start",
                Some(WritePath::Item {
                    id: 7,
                    verb: ItemVerb::Start,
                }),
            ),
            (
                "/api/items/6/drop-cancelled-deps",
                Some(WritePath::Item {
                    id: 6,
                    verb: ItemVerb::DropCancelledDeps,
                }),
            ),
            (
                "/api/items/8/read",
                Some(WritePath::Item {
                    id: 8,
                    verb: ItemVerb::Read,
                }),
            ),
            (
                "/api/items/8/unread",
                Some(WritePath::Item {
                    id: 8,
                    verb: ItemVerb::Unread,
                }),
            ),
            (
                "/api/items/12/reanalyze",
                Some(WritePath::Reanalyze { id: 12 }),
            ),
            (
                "/api/items/3/reopen",
                Some(WritePath::Item {
                    id: 3,
                    verb: ItemVerb::Reopen,
                }),
            ),
            (
                "/api/findings/9/reopen",
                Some(WritePath::ReopenFinding { id: 9 }),
            ),
            (
                "/api/items/4/outputs/9/reread",
                Some(WritePath::RereadOutput { item: 4, output: 9 }),
            ),
            ("/api/items/4/outputs/0/reread", None),
            ("/api/items/4/outputs/x/reread", None),
            ("/api/items/4/outputs/9/view", None),
            ("/api/items/4/outputs/9/reread/x", None),
            ("/api/items/0/outputs/9/reread", None),
            ("/api/findings/0/reopen", None),
            ("/api/findings/x/reopen", None),
            ("/api/findings/9/drop", None),
            ("/api/findings/9", None),
            ("/api/items/0/start", None),
            ("/api/items/-1/start", None),
            ("/api/items/+1/start", None),
            ("/api/items/1/drop", None),
            ("/api/items/1/start/x", None),
            ("/api/items/99999999999999999999/start", None),
            ("/api/items/", None),
            ("/api/backlog", None),
            ("/api/items/analyze/", None),
        ];
        for (path, expected) in table {
            assert_eq!(WritePath::of(path), expected, "{path}");
        }
    }

    #[test]
    fn a_finding_reopen_takes_an_optional_note_and_nothing_else() {
        let path = WritePath::ReopenFinding { id: 4 };
        assert_eq!(
            WriteAction::parse(path, b""),
            Ok(WriteAction::ReopenFinding { id: 4, note: None }),
            "no body"
        );
        assert_eq!(
            WriteAction::parse(path, br#"{"note":"  not\n so  "}"#),
            Ok(WriteAction::ReopenFinding {
                id: 4,
                note: Some("not so".to_owned())
            }),
            "a note is one line"
        );
        for bad in [
            br#"{"force":true}"#.as_slice(),
            br#"{"note":1}"#,
            b"[1]",
            b"note",
        ] {
            let refused = WriteAction::parse(path, bad).unwrap_err();
            assert_eq!(refused.status, 400, "{bad:?}");
        }
        let long = format!(r#"{{"note":"{}"}}"#, "x".repeat(NOTE_MAX + 1));
        assert_eq!(
            WriteAction::parse(path, long.as_bytes())
                .unwrap_err()
                .status,
            400,
            "a long note"
        );
        assert_eq!(
            WriteAction::ReopenFinding { id: 4, note: None }.name(),
            "reopen-finding"
        );
    }

    #[test]
    fn only_the_own_origin_json_and_the_token_are_admitted() {
        let token = Token::random();
        let hex = token.hex();
        assert_eq!(admit(&good(&hex), PORT, &token), Ok(()), "the page");
        let no_browser = WriteHeaders {
            origin: None,
            fetch_site: None,
            ..good(&hex)
        };
        assert_eq!(
            admit(&no_browser, PORT, &token),
            Ok(()),
            "a client that sends neither"
        );
        let localhost = WriteHeaders {
            origin: Some("http://localhost:8740"),
            ..good(&hex)
        };
        assert_eq!(admit(&localhost, PORT, &token), Ok(()), "localhost");
        let tailnet = WriteHeaders {
            origin: Some("https://pc.tail1234.ts.net"),
            tailnet: Some("pc.tail1234.ts.net"),
            ..good(&hex)
        };
        assert_eq!(
            admit(&tailnet, PORT, &token),
            Ok(()),
            "the tailnet name's own origin"
        );
        let on_port = WriteHeaders {
            origin: Some("https://pc.tail1234.ts.net:8443"),
            tailnet: Some("pc.tail1234.ts.net:8443"),
            token: Some("0"),
            ..good(&hex)
        };
        let refused = admit(&on_port, PORT, &token).unwrap_err();
        assert!(
            refused
                .message
                .contains("`headwork dash --tailnet pc.tail1234.ts.net:8443`"),
            "the advice keeps the HTTPS port: {}",
            refused.message
        );
        let other_port = admit(&on_port, 8741, &token).unwrap_err();
        assert!(
            other_port
                .message
                .contains("`headwork dash --port 8741 --tailnet pc.tail1234.ts.net:8443`"),
            "the advice names a dashboard port other than the default: {}",
            other_port.message
        );
        let admitted = WriteHeaders {
            token: Some(&hex),
            ..on_port
        };
        assert_eq!(
            admit(&admitted, PORT, &token),
            Ok(()),
            "a port-bearing tailnet origin with the token"
        );
        for origin in [
            "http://127.0.0.1:8740",
            "http://pc.tail1234.ts.net",
            "https://pc.other.ts.net",
        ] {
            let foreign = WriteHeaders {
                origin: Some(origin),
                ..tailnet
            };
            assert_eq!(
                admit(&foreign, PORT, &token).map_err(|refused| refused.status),
                Err(403),
                "{origin} through the tailnet"
            );
        }
        assert_eq!(
            tailnet_url("pc.tail1234.ts.net", &token),
            format!("https://pc.tail1234.ts.net/#t={hex}"),
            "the phone's address"
        );
        let charset = WriteHeaders {
            content_type: Some("Application/JSON; charset=utf-8"),
            ..good(&hex)
        };
        assert_eq!(admit(&charset, PORT, &token), Ok(()), "a charset");
    }

    #[test]
    fn a_foreign_origin_a_form_type_and_a_missing_or_wrong_token_are_refused() {
        let token = Token::random();
        let hex = token.hex();
        let wrong = token.hex().replace(|c: char| c != '0', "0");
        let refusals = [
            (
                Some("http://evil.example"),
                None,
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                Some("null"),
                None,
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                Some("http://127.0.0.1:9999"),
                None,
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                Some("https://127.0.0.1:8740"),
                None,
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                None,
                Some("cross-site"),
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                None,
                Some("same-site"),
                Some("application/json"),
                Some(hex.as_str()),
                403,
            ),
            (
                None,
                None,
                Some("application/x-www-form-urlencoded"),
                Some(hex.as_str()),
                415,
            ),
            (None, None, Some("text/plain"), Some(hex.as_str()), 415),
            (
                None,
                None,
                Some("multipart/form-data"),
                Some(hex.as_str()),
                415,
            ),
            (None, None, None, Some(hex.as_str()), 415),
            (None, None, Some("application/json"), None, 403),
            (None, None, Some("application/json"), Some(""), 403),
            (
                None,
                None,
                Some("application/json"),
                Some(wrong.as_str()),
                403,
            ),
        ];
        for (origin, fetch_site, content_type, sent, status) in refusals {
            let headers = WriteHeaders {
                despite_pause: false,
                origin,
                fetch_site,
                content_type,
                token: sent,
                tailnet: None,
            };
            assert_eq!(
                admit(&headers, PORT, &token).map_err(|refused| refused.status),
                Err(status),
                "{headers:?}"
            );
        }
    }

    #[test]
    fn a_body_over_the_limit_is_refused() {
        assert_eq!(
            read_body(&[b' '; BODY_MAX][..]).unwrap().len(),
            BODY_MAX,
            "at the limit"
        );
        assert_eq!(
            read_body(&vec![b' '; BODY_MAX + 1][..]).map_err(|refused| refused.status),
            Err(413),
            "over"
        );
    }

    #[test]
    fn an_add_carries_the_flags_the_user_chose_as_a_checked_plan() {
        let flagged = WriteAction::parse(
            WritePath::Add,
            br#"{"project":"demo","text":"An idea","kind":"explore","model":"sonnet","review":2,"close":"silent","merge":"ask"}"#,
        )
        .unwrap();
        assert_eq!(
            flagged,
            WriteAction::Add {
                project: "demo".to_owned(),
                text: "An idea".to_owned(),
                notes: Vec::new(),
                section: None,
                plan: ItemPlan {
                    brief: None,
                    task_kind: Some("explore".to_owned()),
                    model: Some("sonnet".to_owned()),
                    review: Some(2),
                    merge: Some(MergeMode::Ask),
                    close: Some(CloseMode::Silent),
                    effort: None,
                    migration: None,
                    scene: None,
                },
            }
        );
        for body in [
            br#"{"project":"demo","text":"x","model":"gpt"}"#.as_slice(),
            br#"{"project":"demo","text":"x","review":4}"#,
            br#"{"project":"demo","text":"x","close":"never"}"#,
            br#"{"project":"demo","text":"x","merge":"maybe"}"#,
            br#"{"project":"demo","text":"x","kind":"Code Now"}"#,
        ] {
            let refused = WriteAction::parse(WritePath::Add, body).unwrap_err();
            assert_eq!(refused.status, 400, "{}", String::from_utf8_lossy(body));
        }
        assert_eq!(
            WritePath::of("/api/items/7/start-now"),
            Some(WritePath::Item {
                id: 7,
                verb: ItemVerb::StartNow
            })
        );
        assert!(
            WriteAction::Item {
                id: 7,
                verb: ItemVerb::StartNow
            }
            .spawns()
        );
    }

    #[test]
    fn bodies_parse_strictly_with_their_limits() {
        let add = WriteAction::parse(
            WritePath::Add,
            br#"{"project":"demo","text":"An idea","notes":["why"]}"#,
        )
        .unwrap();
        assert_eq!(
            add,
            WriteAction::Add {
                project: "demo".to_owned(),
                text: "An idea".to_owned(),
                notes: vec!["why".to_owned()],
                section: None,
                plan: ItemPlan::default(),
            },
            "add"
        );
        let analyze = WriteAction::parse(
            WritePath::Analyze,
            br#"{"ids":[3,4],"note":"  look\n at it "}"#,
        )
        .unwrap();
        assert_eq!(
            analyze,
            WriteAction::Analyze {
                ids: vec![3, 4],
                note: Some("look at it".to_owned()),
            },
            "analyze"
        );
        let again = WritePath::Reanalyze { id: 5 };
        assert_eq!(
            WriteAction::parse(
                again,
                br#"{"note":"smaller","answers":[{"n":1,"answer":"headwork"},{"n":2,"answer":"  "}]}"#
            )
            .unwrap(),
            WriteAction::Reanalyze {
                id: 5,
                note: Some("smaller; Answer 1: headwork".to_owned()),
            },
            "reanalyze"
        );
        let start = WritePath::Item {
            id: 5,
            verb: ItemVerb::Start,
        };
        for empty in [&b""[..], b"{}", b" \n"] {
            assert_eq!(
                WriteAction::parse(start, empty).unwrap(),
                WriteAction::Item {
                    id: 5,
                    verb: ItemVerb::Start
                },
                "{empty:?}"
            );
        }
        let long = format!(r#"{{"ids":[1],"note":"{}"}}"#, "x".repeat(NOTE_MAX + 1));
        let many: Vec<i64> = (1..=i64::try_from(IDS_MAX).unwrap() + 1).collect();
        let many = serde_json::json!({ "ids": many }).to_string();
        let refusals: [(WritePath, &[u8]); 11] = [
            (WritePath::Add, br#"{"project":"demo"}"#),
            (
                WritePath::Add,
                br#"{"project":"demo","text":"x","owner":"user"}"#,
            ),
            (WritePath::Add, b"project=demo&text=x"),
            (WritePath::Analyze, br#"{"ids":[]}"#),
            (WritePath::Analyze, br#"{"ids":[1,1]}"#),
            (WritePath::Analyze, br#"{"ids":[0]}"#),
            (WritePath::Analyze, long.as_bytes()),
            (WritePath::Cancel, many.as_bytes()),
            (WritePath::Cancel, br#"{"ids":[1],"force":true}"#),
            (start, br#"{"x":1}"#),
            (start, b"[]"),
        ];
        for (path, body) in refusals {
            assert_eq!(
                WriteAction::parse(path, body).map_err(|refused| refused.status),
                Err(400),
                "{path:?} {}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn a_saved_token_is_kept_per_port_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saved_token(dir.path(), 8740), None, "none yet");
        assert_eq!(
            open_target(dir.path(), 8740),
            OpenTarget::ReadOnly("http://127.0.0.1:8740/".to_owned()),
            "the read-only page without one"
        );
        let token = Token::random();
        let other = Token::random();
        save_token(dir.path(), 8740, &token).unwrap();
        save_token(dir.path(), 8741, &other).unwrap();
        assert_eq!(saved_token(dir.path(), 8740), Some(token), "read back");
        assert_eq!(saved_token(dir.path(), 8741), Some(other), "its own port");
        assert_eq!(
            open_target(dir.path(), 8741).url(),
            "http://127.0.0.1:8741/",
            "no server on the port accepts the saved token"
        );
        let again = Token::random();
        save_token(dir.path(), 8740, &again).unwrap();
        assert_eq!(saved_token(dir.path(), 8740), Some(again), "replaced whole");
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "tmp"))
            .collect();
        assert!(left.is_empty(), "no temporary file left: {left:?}");
        std::fs::write(token_file(dir.path(), 8742), "not a token").unwrap();
        assert_eq!(
            saved_token(dir.path(), 8742),
            None,
            "a broken file is no token"
        );
        assert!(
            matches!(open_target(dir.path(), 8742), OpenTarget::ReadOnly(_)),
            "a broken file opens the read-only page"
        );
    }

    #[test]
    fn the_open_message_says_when_the_page_is_read_only_and_how_to_get_a_writable_one() {
        let writable = OpenTarget::Writable("http://127.0.0.1:8740/#t=x".to_owned()).message(8740);
        assert_eq!(
            writable, "port 8740 is already served; opened http://127.0.0.1:8740/#t=x",
            "writable"
        );
        let read_only = OpenTarget::ReadOnly("http://127.0.0.1:8740/".to_owned()).message(8740);
        assert!(
            read_only.contains("read only: no token this server accepts is saved for port 8740")
                && read_only.contains("stop that server and run `headwork dash --open` again"),
            "{read_only}"
        );
    }

    #[test]
    fn a_config_parse_error_is_500() {
        let parse = toml::from_str::<toml::Value>("= broken").unwrap_err();
        assert_eq!(
            failure_status(&anyhow::Error::from(parse).context("loading config")),
            500,
            "toml"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_token_file_is_readable_by_the_user_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        save_token(dir.path(), 8740, &Token::random()).unwrap();
        let mode = std::fs::metadata(token_file(dir.path(), 8740))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }

    #[test]
    fn a_server_starts_with_the_saved_token_and_makes_one_only_when_none_is_saved() {
        let saved = Token::random();
        assert_eq!(starting_token(Some(saved.clone())), saved, "kept");
        assert_ne!(starting_token(None), saved, "nothing saved: a fresh one");
    }

    #[test]
    fn a_rotation_saves_a_fresh_token_that_a_running_server_adopts() {
        let dir = tempfile::tempdir().unwrap();
        let first = Token::random();
        save_token(dir.path(), 8740, &first).unwrap();
        let writes = Writes::new(
            starting_token(saved_token(dir.path(), 8740)),
            dir.path().to_path_buf(),
        );
        assert_eq!(
            writes.token(),
            first,
            "the restarted server keeps the saved token"
        );
        assert_eq!(
            writes.follow_saved(8740).unwrap(),
            Followed::Same,
            "nothing to follow"
        );
        let rotated = rotate_token(dir.path(), 8740).unwrap();
        assert_ne!(rotated, first, "a rotation makes a fresh token");
        assert_eq!(
            saved_token(dir.path(), 8740),
            Some(rotated.clone()),
            "and saves it"
        );
        assert_eq!(
            writes.token(),
            first,
            "the server holds the old one until it follows the file"
        );
        assert_eq!(
            writes.follow_saved(8740).unwrap(),
            Followed::Adopted,
            "adopted"
        );
        assert_eq!(
            writes.token(),
            rotated,
            "the server holds the rotated token"
        );
        let clone = writes.clone();
        assert_eq!(clone.token(), rotated, "every handle of the server sees it");
        assert_eq!(
            admit(&good(&first.hex()), PORT, &writes.token())
                .unwrap_err()
                .status,
            403,
            "the old token no longer writes"
        );
        assert_eq!(
            admit(&good(&rotated.hex()), PORT, &writes.token()),
            Ok(()),
            "the new one does"
        );
    }

    #[test]
    fn a_lost_token_file_is_saved_again_with_the_held_token() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        assert_eq!(
            writes.follow_saved(8740).unwrap(),
            Followed::Restored,
            "no file: saved"
        );
        assert_eq!(
            saved_token(dir.path(), 8740),
            Some(writes.token()),
            "the held token"
        );
        std::fs::write(token_file(dir.path(), 8740), "not a token").unwrap();
        assert_eq!(
            writes.follow_saved(8740).unwrap(),
            Followed::Restored,
            "garbled: saved again"
        );
        assert_eq!(
            saved_token(dir.path(), 8740),
            Some(writes.token()),
            "the held token again"
        );
        let gone = dir.path().join("gone");
        let orphan = Writes::new(Token::random(), gone.clone());
        assert_eq!(
            orphan.follow_saved(8740).unwrap(),
            Followed::NoHome,
            "no home: nothing written"
        );
        assert!(!gone.exists(), "the folder is not made again");
    }

    #[test]
    fn notes_are_appended_to_the_dashboards_log_with_their_time() {
        let dir = tempfile::tempdir().unwrap();
        log_note(dir.path(), 8740, "first");
        log_note(dir.path(), 8740, "second");
        let log = std::fs::read_to_string(log_file(dir.path(), 8740)).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(lines.first().unwrap().ends_with(" first"), "{log}");
        assert!(
            lines
                .get(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .parse::<u64>()
                .is_ok(),
            "each line starts with its time: {log}"
        );
        assert!(
            !log_file(dir.path(), 8740)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(TOKEN_FILE_PREFIX),
            "the log is no token file"
        );
    }

    #[test]
    fn an_unreadable_token_file_is_left_alone_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(token_file(dir.path(), 8740)).unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        assert!(
            writes.follow_saved(8740).is_err(),
            "a read error is reported"
        );
        assert!(
            token_file(dir.path(), 8740).is_dir(),
            "and nothing is written over it"
        );
        assert!(
            read_saved(dir.path(), 8740).is_err(),
            "unreadable, not missing"
        );
    }

    #[test]
    fn a_failed_save_keeps_the_token_file_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let kept = Token::random();
        save_token(dir.path(), 8740, &kept).unwrap();
        let temp = dir.path().join(format!(
            "{TOKEN_FILE_PREFIX}8740.{}.tmp",
            std::process::id()
        ));
        std::fs::create_dir(&temp).unwrap();
        assert!(
            save_token(dir.path(), 8740, &Token::random()).is_err(),
            "the temporary file cannot be made"
        );
        assert_eq!(
            saved_token(dir.path(), 8740),
            Some(kept),
            "the kept token survives"
        );
    }

    #[test]
    fn an_infrastructure_failure_is_500_and_a_refusal_409() {
        let refusal =
            anyhow::Error::from(Refusal::wrong_state("#3 is already backlog")).context("starting");
        assert_eq!(failure_status(&refusal), 409, "a typed refusal");
        let plain = anyhow::anyhow!("#3 is already backlog");
        assert_eq!(failure_status(&plain), 500, "an untyped error is a fault");
        let disk = anyhow::Error::from(std::io::Error::other("disk full")).context("exporting");
        assert_eq!(failure_status(&disk), 500, "io");
        let json = anyhow::Error::from(serde_json::from_str::<u8>("x").unwrap_err());
        assert_eq!(failure_status(&json), 500, "json");
        let proc = anyhow::Error::from(ProcError::Spawn {
            program: "git".to_owned(),
            source: std::io::Error::other("gone"),
        });
        assert_eq!(failure_status(&proc), 500, "an adapter");
        let unknown = anyhow::Error::from(StoreError::UnknownTask(4));
        assert_eq!(
            failure_status(&unknown),
            409,
            "an unknown id is the caller's"
        );
        let first = anyhow::Error::from(StoreError::BadBacklogRow {
            id: 3,
            source: Box::new(StoreError::UnknownTask(4)),
        });
        assert_eq!(
            failure_status(&first),
            500,
            "the first classified cause decides"
        );
        let respawn = anyhow::Error::from(HostError::Failed {
            command: "new-split".to_owned(),
            message: "no wmux".to_owned(),
        })
        .context("also: dropping demo-x: database is locked");
        assert_eq!(
            failure_status(&respawn),
            500,
            "a respawn's undo notes keep the cause"
        );
    }

    #[test]
    fn every_store_error_is_classified_and_broken_data_is_500() {
        let backlog = || headwork_core::backlog::BacklogError::BadDate("x".to_owned());
        let refusals = [
            StoreError::UnknownTask(1),
            StoreError::UnknownBacklogItem(1),
            StoreError::BacklogRefused {
                id: 1,
                reason: "no".to_owned(),
            },
            StoreError::BacklogAddRefused("no".to_owned()),
            StoreError::ParkRefused("parking".to_owned()),
            StoreError::NotQueued("t".to_owned()),
            StoreError::NameTaken("t".to_owned()),
            StoreError::UnknownRule(1),
            StoreError::NotALead {
                lead: "t".to_owned(),
                reason: "no",
            },
            StoreError::InvalidBacklogItem(backlog()),
        ];
        for error in refusals {
            let text = error.to_string();
            assert_eq!(failure_status(&anyhow::Error::from(error)), 409, "{text}");
        }
        let broken = [
            StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows),
            StoreError::SchemaTooNew { found: 9, known: 1 },
            StoreError::SchemaBehind { found: 1, known: 9 },
            StoreError::OutOfRange(-1),
            StoreError::BadBacklogDate(backlog()),
            StoreError::BadBacklogRow {
                id: 1,
                source: Box::new(StoreError::OutOfRange(-1)),
            },
            StoreError::Json(serde_json::from_str::<u8>("x").unwrap_err()),
        ];
        for error in broken {
            let text = error.to_string();
            assert_eq!(failure_status(&anyhow::Error::from(error)), 500, "{text}");
        }
    }

    #[test]
    fn a_sqlite_host_or_config_failure_under_context_is_500() {
        let sqlite = anyhow::Error::from(StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
            .context("opening the store");
        assert_eq!(failure_status(&sqlite), 500, "sqlite");
        let host = anyhow::Error::from(HostError::Failed {
            command: "list".to_owned(),
            message: "no wmux".to_owned(),
        })
        .context("spawning");
        assert_eq!(failure_status(&host), 500, "host");
        let config = anyhow::Error::from(ConfigError::UpdateProject(
            headwork_core::ProjectName::headwork(),
        ))
        .context("loading");
        assert_eq!(failure_status(&config), 500, "config");
    }

    fn outcome(item: i64, status: Option<u16>) -> ItemOutcome {
        ItemOutcome {
            item,
            change: status.is_none().then(plain_change),
            refused: status.map(|status| format!("failed with {status}")),
            status,
        }
    }

    #[test]
    fn a_cancel_answers_500_on_any_broken_item_else_200_on_any_cancelled_else_409() {
        let table = [
            (vec![outcome(1, None), outcome(2, Some(409))], 200),
            (vec![outcome(1, None), outcome(2, Some(500))], 500),
            (vec![outcome(1, Some(409)), outcome(2, Some(409))], 409),
            (vec![outcome(1, Some(409)), outcome(2, Some(500))], 500),
        ];
        for (outcomes, want) in table {
            let answer = cancelled(&outcomes).unwrap();
            assert_eq!(answer.status, want, "{}", answer.body);
        }
        let answer = cancelled(&[outcome(3, Some(500))]).unwrap();
        assert_eq!(answer.body["results"][0]["status"], 500, "{}", answer.body);
    }

    fn plain_change() -> Change {
        Change {
            items: vec!["#1 started".to_owned()],
            spawned: None,
            spawn_failed: None,
            queue: Vec::new(),
            integration: None,
            wip_over: None,
        }
    }

    fn started(item: i64) -> backlog::Started {
        backlog::Started {
            item,
            task: "demo-task".to_owned(),
            state: headwork_core::TaskState::Queued,
            plan: None,
            queue: Vec::new(),
            unlinked: None,
            note_failed: None,
        }
    }

    #[test]
    fn a_change_answers_500_when_its_spawn_failed_or_its_task_is_unlinked() {
        let plain = changed(&plain_change()).unwrap();
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert!(plain.body.get("error").is_none(), "{}", plain.body);

        let failed = changed(&Change {
            spawn_failed: Some("worktree busy".to_owned()),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(failed.status, 500, "{}", failed.body);
        assert_eq!(failed.body["error"], "worktree busy");

        let unlinked = changed(&Change {
            spawned: Some(backlog::Started {
                unlinked: Some("item moved".to_owned()),
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "item moved");
    }

    #[test]
    fn analyzed_warns_on_a_lost_note_fails_on_an_unlinked_task_and_refuses_when_none_started() {
        let noted = analyzed(&[AnalyzeResult {
            item: 7,
            spawned: Some(backlog::Started {
                note_failed: Some("locked".to_owned()),
                ..started(7)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(noted.status, 200, "{}", noted.body);
        let warning = noted.body["warning"].as_str().unwrap();
        assert!(
            warning.contains("#7") && warning.contains("locked"),
            "{warning}"
        );

        let unlinked = analyzed(&[AnalyzeResult {
            item: 8,
            spawned: Some(backlog::Started {
                unlinked: Some("not linked".to_owned()),
                ..started(8)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "not linked");

        let refused = analyzed(&[AnalyzeResult {
            item: 9,
            spawned: None,
            refused: Some("for you".to_owned()),
        }])
        .unwrap();
        assert_eq!(refused.status, 409, "{}", refused.body);
        assert!(refused.body.get("error").is_none(), "{}", refused.body);
    }

    fn after_a_pause(
        writes: &Writes,
        flag: &Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<bool> {
        let writes = writes.clone();
        let flag = Arc::clone(flag);
        std::thread::spawn(move || {
            let inner = writes.clone();
            restart_when_idle(
                &writes,
                || inner.busy(),
                || flag.store(true, std::sync::atomic::Ordering::SeqCst),
            )
        })
    }

    #[test]
    fn restart_when_idle_waits_for_the_write_lock_and_exits_only_when_started() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let writes = Writes::new(Token::random(), PathBuf::from("unused"));
        let flag = Arc::new(AtomicBool::new(false));
        let guard = writes.hold();
        let thread = after_a_pause(&writes, &flag);
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !flag.load(Ordering::SeqCst),
            "the restart waits for the lock"
        );
        drop(guard);
        assert!(
            thread.join().unwrap(),
            "the replacement started while the restart held the lock"
        );
        assert!(
            flag.load(Ordering::SeqCst),
            "exit ran once the lock was free"
        );

        let exited = AtomicBool::new(false);
        let started = restart_when_idle(&writes, || false, || exited.store(true, Ordering::SeqCst));
        assert!(!started);
        assert!(
            !exited.load(Ordering::SeqCst),
            "no exit when the replacement did not start"
        );
    }

    fn failed_pane(name: &str) -> Pumped {
        Pumped {
            name: name.to_owned(),
            outcome: Outcome::Failed {
                error: "wmux is not running".to_owned(),
            },
        }
    }

    #[test]
    fn only_the_writes_own_failed_pane_answers_500_and_another_tasks_warns() {
        let start = changed(&Change {
            spawned: Some(backlog::Started {
                queue: vec![failed_pane("demo-task"), failed_pane("demo-other")],
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(start.status, 500, "{}", start.body);
        let error = start.body["error"].as_str().unwrap();
        assert!(
            error.contains("demo-task") && error.contains("wmux is not running"),
            "{error}"
        );
        assert!(!error.contains("demo-other"), "{error}");
        let warning = start.body["warning"].as_str().unwrap();
        assert!(
            warning.contains("demo-other: queued task's pane could not be opened"),
            "{warning}"
        );

        let other = changed(&Change {
            spawned: Some(backlog::Started {
                queue: vec![failed_pane("demo-other")],
                ..started(1)
            }),
            ..plain_change()
        })
        .unwrap();
        assert_eq!(other.status, 200, "another task's pane: {}", other.body);
        assert!(other.body.get("warning").is_some(), "{}", other.body);

        let pumped = changed(&Change {
            queue: vec![failed_pane("demo-child")],
            ..plain_change()
        })
        .unwrap();
        assert_eq!(
            pumped.status, 200,
            "an epic's pump has no own task: {}",
            pumped.body
        );
        assert!(
            pumped.body["warning"]
                .as_str()
                .unwrap()
                .contains("demo-child"),
            "{}",
            pumped.body
        );

        let waiting = changed(&Change {
            queue: vec![Pumped {
                name: "demo-task".to_owned(),
                outcome: Outcome::Waiting {
                    reason: "slots full".to_owned(),
                },
            }],
            ..plain_change()
        })
        .unwrap();
        assert_eq!(
            waiting.status, 200,
            "a queued task is no failure: {}",
            waiting.body
        );
        assert!(waiting.body.get("warning").is_none(), "{}", waiting.body);

        let analyze = analyzed(&[AnalyzeResult {
            item: 4,
            spawned: Some(backlog::Started {
                queue: vec![failed_pane("demo-task")],
                ..started(4)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(analyze.status, 500, "{}", analyze.body);
        let analyze_other = analyzed(&[AnalyzeResult {
            item: 4,
            spawned: Some(backlog::Started {
                queue: vec![failed_pane("demo-other")],
                ..started(4)
            }),
            refused: None,
        }])
        .unwrap();
        assert_eq!(analyze_other.status, 200, "{}", analyze_other.body);
        assert!(
            analyze_other.body.get("warning").is_some(),
            "{}",
            analyze_other.body
        );
    }

    fn retry_of(queue: Vec<Pumped>) -> Retried {
        Retried {
            respawned: headwork_core::backlog::Respawned {
                item: 5,
                text: "Lost".to_owned(),
                old_task: Some("demo-old".to_owned()),
                task: "demo-new".to_owned(),
            },
            queue,
            unlinked: None,
            uncounted: None,
        }
    }

    #[test]
    fn a_retry_fails_on_an_unlinked_task_or_its_own_failed_pane_and_warns_on_the_rest() {
        let plain = retried(&retry_of(Vec::new())).unwrap();
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert!(plain.body.get("warning").is_none(), "{}", plain.body);
        assert_eq!(
            plain.body["respawned"]["task"], "demo-new",
            "{}",
            plain.body
        );

        let unlinked = retried(&Retried {
            unlinked: Some("the item moved".to_owned()),
            ..retry_of(Vec::new())
        })
        .unwrap();
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "the item moved");

        let own = retried(&retry_of(vec![failed_pane("demo-new")])).unwrap();
        assert_eq!(own.status, 500, "{}", own.body);
        assert!(
            own.body["error"].as_str().unwrap().contains("demo-new"),
            "{}",
            own.body
        );

        let uncounted = retried(&Retried {
            uncounted: Some("not counted".to_owned()),
            ..retry_of(Vec::new())
        })
        .unwrap();
        assert_eq!(uncounted.status, 200, "{}", uncounted.body);
        assert_eq!(uncounted.body["warning"], "not counted");
        assert!(uncounted.body.get("error").is_none(), "{}", uncounted.body);

        let other = retried(&retry_of(vec![failed_pane("demo-other")])).unwrap();
        assert_eq!(other.status, 200, "{}", other.body);
        assert!(
            other.body["warning"]
                .as_str()
                .unwrap()
                .contains("demo-other"),
            "{}",
            other.body
        );
    }

    fn post<'a>(writes: &'a Writes, headers: &WriteHeaders<'_>) -> HeldAnswer<'a> {
        writes.answer_held(
            WritePath::Add,
            headers,
            PORT,
            &br#"{"project":"demo","text":"x"}"#[..],
        )
    }

    #[test]
    #[expect(
        clippy::significant_drop_tightening,
        reason = "each held answer is consumed by `respond` at the point the test checks the lock"
    )]
    fn a_write_is_answered_before_its_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let hex = writes.token().hex();
        let written = post(&writes, &good(&hex));
        assert!(written.holds_lock(), "an admitted write holds the lock");
        assert_eq!(
            written.answer().status,
            500,
            "no config in an empty home: {}",
            written.answer().body
        );
        let mut held_while_answering = None;
        written.respond(|_| held_while_answering = Some(writes.busy()));
        assert_eq!(
            held_while_answering,
            Some(true),
            "the response is sent under the lock"
        );
        assert!(!writes.busy(), "and the lock is released after it");
        let refused = post(
            &writes,
            &WriteHeaders {
                token: None,
                ..good(&hex)
            },
        );
        assert!(!refused.holds_lock(), "a refused write holds no lock");
        refused.respond(|answer| {
            assert_eq!(answer.status, 403, "{}", answer.body);
            assert!(!writes.busy(), "a refused write never takes the lock");
        });
    }

    #[test]
    #[expect(
        clippy::significant_drop_tightening,
        reason = "each held answer is consumed by `respond` at the point the test checks the lock"
    )]
    fn a_write_while_another_holds_the_lock_answers_503_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let hex = writes.token().hex();
        let first = post(&writes, &good(&hex));
        assert!(first.holds_lock());
        let second = post(&writes, &good(&hex));
        assert!(!second.holds_lock(), "the second write holds no lock");
        assert_eq!(second.answer().status, 503, "{}", second.answer().body);
        assert_eq!(
            second.answer().body["error"],
            "another write is running; try again"
        );
        second.respond(|_| ());
        assert!(writes.busy(), "the first write still holds the lock");
        first.respond(|_| ());
        assert!(!writes.busy());

        let restart = writes.hold();
        let during = post(&writes, &good(&hex));
        assert_eq!(
            during.answer().status,
            503,
            "a restart's hold refuses writes too"
        );
        during.respond(|_| ());
        drop(restart);
        let after = post(&writes, &good(&hex));
        assert!(after.holds_lock(), "after the release a write runs");
        after.respond(|_| ());
    }
}
