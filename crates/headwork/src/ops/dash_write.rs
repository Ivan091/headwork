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
//! [`super::actions::EVENT_DASH_WRITE`] event naming the action, the items and the outcome; the response is sent before the lock is
//! released ([`HeldAnswer`]). A request refused before admission, or answered 503, writes nothing, not even an event. No
//! route reaches a task operation other than through those ops (a start's spawn, a cancel's drop of the item's own task).

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result};
use headwork_core::Actor;

use super::Env;
use super::actions::{ActionPath, ItemVerb, WriteAction, WriteAnswer, WritePath, run};
use super::actions_parse::Refused;
use super::detached::SystemDetach;
use crate::home::Home;

pub use headwork_core::guard::dash_write::{TOKEN_FILE_PREFIX, TOKEN_HEADER};

/// The header the page sends after the user confirmed a start despite a dispatch pause.
pub const DESPITE_PAUSE_HEADER: &str = "X-Headwork-Despite-Pause";

/// The largest body a write takes.
pub const BODY_MAX: usize = 16 * 1024;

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
            "/api/items/read-all" => return Some(Self::ReadAll),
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
            Self::ReadAll => "/api/items/read-all".to_owned(),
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
        }
    }
}

/// One path per write the server knows: every [`WritePath`] kind, every [`ItemVerb`] and every [`ActionPath`]. The
/// guard's list of write paths must hold each of them.
#[must_use]
pub fn route_samples() -> Vec<String> {
    WritePath::every()
        .into_iter()
        .map(WritePath::sample)
        .collect()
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
    use crate::ops::actions::failure_status;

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
    fn a_saved_token_is_kept_per_port_and_read_back() {
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
        let dir = crate::test_tmp::tempdir();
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
