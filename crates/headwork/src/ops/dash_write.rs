//! The dashboard's write API (`docs/dashboard.md`, section 8a): loopback `POST` routes that run the backlog's own ops as the
//! user.
//!
//! A hostile page in the user's browser can reach `127.0.0.1`, by a plain form post or through DNS rebinding, so every
//! write must pass, in order: the `Host` check of [`super::dash::route`]; an `Origin`, when sent, that is this server's
//! own; a `Sec-Fetch-Site`, when sent, of `same-origin` or `none`; `Content-Type: application/json`; and the per-run
//! [`Token`] in the `X-Headwork-Token` header, compared in constant time. The JSON type and the custom header make a
//! cross-site request need a preflight, and the server answers no `OPTIONS` and sends no CORS header, so the preflight
//! fails. The token reaches the page only in the URL fragment `headwork dash` prints or opens, which no request carries,
//! and no `GET` answer holds it.
//!
//! Each admitted write takes the server's write lock, so writes run one at a time and an update's restart waits for the one
//! in flight; it opens the store writable for that call and runs the same `ops::backlog` function as the CLI, actor user,
//! then logs a [`EVENT_DASH_WRITE`] event naming the action, the items and the outcome. A request refused before admission
//! writes nothing, not even an event. No route reaches a task operation other than through those ops (a start's spawn, a
//! cancel's drop of the item's own task).

use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Context, Result};
use headwork_adapters::host::HostError;
use headwork_core::{Actor, ConfigError};
use headwork_store::{ItemShape, Store, StoreError};
use serde::{Deserialize, Serialize};

use super::Env;
use super::backlog::{self, AddRequest, AnalyzeResult, Change};
use super::resume_backlog::{self, Retried};
use super::spawn::{Outcome, Pumped};
use crate::home::Home;

/// The header that carries the token.
pub const TOKEN_HEADER: &str = "X-Headwork-Token";

/// The file in the home folder that holds the token of the server on a port: `dash-token-<port>`.
pub const TOKEN_FILE_PREFIX: &str = "dash-token-";

/// The event each write logs: `{action, items, status, error?}`, actor user.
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

/// The per-run secret a write must carry: 32 bytes from the system's random source.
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

/// Saves the token of the server on `port` ([`token_file`]), whole or not at all.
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
    std::fs::read_to_string(token_file(home, port))
        .ok()
        .and_then(|text| Token::parse(text.trim()))
}

/// The token a starting server uses: the saved one with `keep`, else a fresh one.
///
/// headwork passes `keep` when it saved a token for the server it starts, or when the server replaces one an update
/// outdated; a fresh token is made when none is saved.
#[must_use]
pub fn starting_token(saved: Option<Token>, keep: bool) -> Token {
    saved.filter(|_| keep).unwrap_or_else(Token::random)
}

/// The address `headwork dash --open` opens for a server already running on `port`: its page with the token saved for
/// that port, else the read-only page.
#[must_use]
pub fn open_url(home: &Path, port: u16) -> String {
    saved_token(home, port).map_or_else(
        || format!("http://127.0.0.1:{port}/"),
        |token| page_url(port, &token),
    )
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
    /// `POST /api/items/<id>/reanalyze`: analyze an item again with the user's note and answers.
    Reanalyze {
        /// The item.
        id: i64,
    },
    /// `POST /api/items/<id>/<verb>`, a verb without a body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
}

/// What a body-less write does with one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemVerb {
    /// The user's start: the unblock of an analysis under review, else `backlog start` (an idea never analyzed is
    /// refused by the guard).
    Start,
    /// Park an analysis under review back in the backlog.
    Later,
    /// Respawn the task of an item whose task was lost or ended partial.
    Retry,
    /// Take a blocked item back to where it was.
    Unblock,
    /// Take a done or cancelled item back to the backlog.
    Reopen,
}

impl ItemVerb {
    const fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Later => "later",
            Self::Retry => "retry",
            Self::Unblock => "unblock",
            Self::Reopen => "reopen",
        }
    }

    fn of(word: &str) -> Option<Self> {
        [
            Self::Start,
            Self::Later,
            Self::Retry,
            Self::Unblock,
            Self::Reopen,
        ]
        .into_iter()
        .find(|verb| verb.word() == word)
    }
}

impl WritePath {
    /// The write a URL path names, or `None` when it names none. A query string names none.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        match path {
            "/api/items" => return Some(Self::Add),
            "/api/items/analyze" => return Some(Self::Analyze),
            "/api/items/cancel" => return Some(Self::Cancel),
            _ => {}
        }
        let (id, verb) = path.strip_prefix("/api/items/")?.split_once('/')?;
        if id.is_empty() || id.len() > 18 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let id: i64 = id.parse().ok().filter(|id| *id > 0)?;
        if verb == "reanalyze" {
            return Some(Self::Reanalyze { id });
        }
        Some(Self::Item {
            id,
            verb: ItemVerb::of(verb)?,
        })
    }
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
        let own = [
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ];
        if !own.iter().any(|own| own == origin) {
            return Err(Refused::new(
                403,
                "the Origin is not this loopback server: writes come only from the dashboard page",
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
        return Err(Refused::new(
            403,
            "a write needs the page's token (X-Headwork-Token): open the page with `headwork dash --open`",
        ));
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
    /// Analyze one item again; `note` holds the user's note and answers as one line.
    Reanalyze {
        /// The item.
        id: i64,
        /// The note and answers.
        note: Option<String>,
    },
    /// One item, no body.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
}

impl WriteAction {
    /// The write `path` asks for with `body` (JSON; empty for a body-less verb). Pure.
    ///
    /// # Errors
    ///
    /// A [`Refused`] with 400 for a body that does not parse, has unknown fields, or passes a limit.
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
                Ok(Self::Add {
                    project: add.project,
                    text: add.text,
                    notes: add.notes,
                    section: add.section,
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
            WritePath::Item { id, verb } => {
                let _empty: EmptyBody = serde_json::from_slice(body).map_err(bad)?;
                Ok(Self::Item { id, verb })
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
            Self::Reanalyze { .. } => "reanalyze",
            Self::Item { verb, .. } => verb.word(),
        }
    }

    fn items(&self) -> Vec<i64> {
        match self {
            Self::Add { .. } => Vec::new(),
            Self::Analyze { ids, .. } | Self::Cancel { ids, .. } => ids.clone(),
            Self::Reanalyze { id, .. } | Self::Item { id, .. } => vec![*id],
        }
    }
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
    /// Why not, when it was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// What a write answers: its HTTP status and its JSON body.
///
/// The status is 200 done; 409 refused by the guard or an op; 500 when the store, the disk or a spawn failed, a pane could
/// not be opened, or a task was spawned and not linked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: serde_json::Value,
}

/// Runs `action` through the backlog ops with `env` (actor user), then logs [`EVENT_DASH_WRITE`].
///
/// A write over several items answers 200 when at least one was done; each item's own refusal is in its outcome and the
/// event lists the refused ids.
#[must_use]
pub fn run(store: &mut Store, env: &Env<'_>, action: &WriteAction) -> WriteAnswer {
    let (status, mut body) = match act(store, env, action) {
        Ok(answer) => (answer.status, answer.body),
        Err(error) => (
            failure_status(&error),
            serde_json::json!({ "error": format!("{error:#}") }),
        ),
    };
    let mut event = serde_json::json!({
        "action": action.name(),
        "items": action.items(),
        "status": status,
    });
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
    if let Err(error) = store.append_event(Actor::User, None, None, EVENT_DASH_WRITE, &event) {
        body["audit_failed"] = serde_json::Value::String(error.to_string());
    }
    WriteAnswer { status, body }
}

/// The status of a failed op: 500 when the store, the disk, the config or the terminal host failed under it, 409 for a
/// refusal.
#[must_use]
pub fn failure_status(error: &anyhow::Error) -> u16 {
    let broken = error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some()
            || cause.downcast_ref::<HostError>().is_some()
            || cause.downcast_ref::<ConfigError>().is_some()
            || matches!(
                cause.downcast_ref::<StoreError>(),
                Some(
                    StoreError::Sqlite(_)
                        | StoreError::SchemaTooNew { .. }
                        | StoreError::SchemaBehind { .. }
                )
            )
    });
    if broken { 500 } else { 409 }
}

fn act(store: &mut Store, env: &Env<'_>, action: &WriteAction) -> Result<WriteAnswer> {
    match action {
        WriteAction::Add {
            project,
            text,
            notes,
            section,
        } => {
            let request = AddRequest {
                project: project.clone(),
                text: text.clone(),
                section: section.clone(),
                owner: None,
                not_before: None,
                due: None,
                notes: notes.clone(),
                shape: ItemShape::default(),
            };
            done(&backlog::add(store, env, &request)?)
        }
        WriteAction::Analyze { ids, note } => {
            let results = backlog::analyze(store, env, ids, note.as_deref())?;
            Ok(analyzed(&results))
        }
        WriteAction::Reanalyze { id, note } => {
            let results = backlog::analyze(store, env, &[*id], note.as_deref())?;
            Ok(analyzed(&results))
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
                        },
                        Err(error) => ItemOutcome {
                            item: id,
                            change: None,
                            refused: Some(format!("{error:#}")),
                        },
                    },
                )
                .collect();
            let any = outcomes.iter().any(|outcome| outcome.change.is_some());
            Ok(WriteAnswer {
                status: if any { 200 } else { 409 },
                body: serde_json::json!({ "results": outcomes }),
            })
        }
        WriteAction::Item {
            id,
            verb: ItemVerb::Retry,
        } => Ok(retried(&resume_backlog::retry(store, env, *id)?)),
        WriteAction::Item { id, verb } => {
            let id = *id;
            let change = match verb {
                ItemVerb::Start => backlog::start_or_go(store, env, id)?,
                ItemVerb::Later => backlog::later(store, env, id)?,
                ItemVerb::Unblock => backlog::unblock(store, env, id)?,
                ItemVerb::Reopen => backlog::reopen(store, env, id)?,
                ItemVerb::Retry => return Ok(retried(&resume_backlog::retry(store, env, id)?)),
            };
            Ok(changed(&change))
        }
    }
}

/// A change that moved its item but whose spawn failed, or whose task runs unlinked, answers 500 with the change and why.
fn changed(change: &Change) -> WriteAnswer {
    let mut problems: Vec<String> = change.spawn_failed.iter().cloned().collect();
    if let Some(started) = &change.spawned {
        problems.extend(started.unlinked.iter().cloned());
        problems.extend(failed_starts(&started.queue));
    }
    problems.extend(failed_starts(&change.queue));
    with_problems(
        serde_json::to_value(change).unwrap_or_default(),
        200,
        &problems,
    )
}

fn retried(retried: &Retried) -> WriteAnswer {
    let mut problems = retried.notes.clone();
    problems.extend(failed_starts(&retried.queue));
    with_problems(
        serde_json::to_value(retried).unwrap_or_default(),
        200,
        &problems,
    )
}

/// The queued tasks whose pane could not be opened (the task is `failed`), one line each.
fn failed_starts(queue: &[Pumped]) -> Vec<String> {
    queue
        .iter()
        .filter_map(|pumped| match &pumped.outcome {
            Outcome::Failed { error } => Some(format!(
                "{}: the pane could not be opened: {error}",
                pumped.name
            )),
            Outcome::Started { .. } | Outcome::Waiting { .. } => None,
        })
        .collect()
}

/// `body` answered with `status`, or 500 with the problems as its `error` when there are any.
fn with_problems(mut body: serde_json::Value, status: u16, problems: &[String]) -> WriteAnswer {
    if problems.is_empty() {
        return WriteAnswer { status, body };
    }
    body["error"] = serde_json::Value::String(problems.join("; "));
    WriteAnswer { status: 500, body }
}

fn analyzed(results: &[AnalyzeResult]) -> WriteAnswer {
    let any = results.iter().any(|result| result.spawned.is_some());
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    for result in results {
        let Some(started) = &result.spawned else {
            continue;
        };
        problems.extend(started.unlinked.iter().cloned());
        problems.extend(failed_starts(&started.queue));
        if let Some(why) = &started.note_failed {
            notes.push(format!("#{}: the note was not added: {why}", result.item));
        }
    }
    let mut body = serde_json::json!({ "results": results });
    if !notes.is_empty() {
        body["warning"] = serde_json::Value::String(notes.join("; "));
    }
    with_problems(body, if any { 200 } else { 409 }, &problems)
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
    token: Token,
    home: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Writes {
    /// The writes of a server with `token` over the home folder `home`.
    #[must_use]
    pub fn new(token: Token, home: PathBuf) -> Self {
        Self {
            token,
            home,
            lock: Arc::new(Mutex::new(())),
        }
    }

    /// The per-run token.
    #[must_use]
    pub const fn token(&self) -> &Token {
        &self.token
    }

    /// The home folder.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Whether a write holds the lock now.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.lock.try_lock().is_err()
    }

    /// Waits for the write in flight, if any, and keeps every other write out while the guard lives.
    ///
    /// An update's restart holds it until the process ends.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers a `POST` to `path`: admits it by `headers`, reads and parses the body, then, holding the write lock, opens
    /// the home's config and store writable and runs it as the user.
    #[must_use]
    pub fn answer(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> WriteAnswer {
        self.answer_held(path, headers, port, body).0
    }

    /// [`Writes::answer`], returning with the answer the write lock it ran under, when it was admitted: the server sends
    /// the response before it drops the guard, so an update's restart, which takes the same lock, never cuts a finished
    /// write's response.
    #[must_use]
    pub fn answer_held(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> (WriteAnswer, Option<MutexGuard<'_, ()>>) {
        let refusal = |refused: Refused| WriteAnswer {
            status: refused.status,
            body: serde_json::json!({ "error": refused.message }),
        };
        let action = match admit(headers, port, &self.token)
            .and_then(|()| read_body(body))
            .and_then(|body| WriteAction::parse(path, &body))
        {
            Ok(action) => action,
            Err(refused) => return (refusal(refused), None),
        };
        let held = self.hold();
        let answer = self.run_admitted(&action).unwrap_or_else(refusal);
        (answer, Some(held))
    }

    fn run_admitted(&self, action: &WriteAction) -> Result<WriteAnswer, Refused> {
        let failed = |error: anyhow::Error| Refused::new(500, format!("{error:#}"));
        let home = Home::at(Some(self.home.clone())).map_err(failed)?;
        let config = home.load_config().map_err(failed)?;
        let mut store = home.open_store().map_err(failed)?;
        let host = super::host_for(&config).map_err(failed)?;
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
        Ok(run(&mut store, &env, action))
    }
}

/// Sends a write's answer through `respond`, then releases the write lock it ran under, in that order, so an update's
/// restart (which takes the lock) never cuts a finished write's response.
pub fn respond_then_release(
    written: (WriteAnswer, Option<MutexGuard<'_, ()>>),
    respond: impl FnOnce(WriteAnswer),
) {
    let (answer, held) = written;
    respond(answer);
    drop(held);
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
            origin: Some("http://127.0.0.1:8740"),
            fetch_site: Some("same-origin"),
            content_type: Some("application/json"),
            token: Some(token),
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
                origin,
                fetch_site,
                content_type,
                token: sent,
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
            open_url(dir.path(), 8740),
            "http://127.0.0.1:8740/",
            "the read-only page without one"
        );
        let token = Token::random();
        let other = Token::random();
        save_token(dir.path(), 8740, &token).unwrap();
        save_token(dir.path(), 8741, &other).unwrap();
        assert_eq!(
            saved_token(dir.path(), 8740),
            Some(token.clone()),
            "read back"
        );
        assert_eq!(
            saved_token(dir.path(), 8741),
            Some(other.clone()),
            "its own port"
        );
        assert_eq!(
            open_url(dir.path(), 8740),
            page_url(8740, &token),
            "the port's own token"
        );
        assert_eq!(
            open_url(dir.path(), 8741),
            page_url(8741, &other),
            "never another port's"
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
    fn a_server_keeps_the_saved_token_only_when_told_to() {
        let saved = Token::random();
        assert_eq!(starting_token(Some(saved.clone()), true), saved, "kept");
        assert_ne!(
            starting_token(Some(saved.clone()), false),
            saved,
            "a plain start makes its own"
        );
        assert_ne!(
            starting_token(None, true),
            saved,
            "nothing saved: a fresh one"
        );
    }

    #[test]
    fn an_infrastructure_failure_is_500_and_a_refusal_409() {
        let refusal = anyhow::anyhow!("#3 is already backlog");
        assert_eq!(failure_status(&refusal), 409, "refusal");
        let disk = anyhow::Error::from(std::io::Error::other("disk full")).context("exporting");
        assert_eq!(failure_status(&disk), 500, "io");
        let schema = anyhow::Error::from(StoreError::SchemaTooNew {
            found: 99,
            known: 1,
        });
        assert_eq!(failure_status(&schema), 500, "schema");
        let unknown = anyhow::Error::from(StoreError::UnknownTask(4));
        assert_eq!(
            failure_status(&unknown),
            409,
            "an unknown id is the caller's"
        );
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
        let config = anyhow::Error::from(ConfigError::TodoConflict {
            origin: "config.toml".to_owned(),
            key: "file".to_owned(),
        })
        .context("loading");
        assert_eq!(failure_status(&config), 500, "config");
    }

    fn plain_change() -> Change {
        Change {
            items: vec!["#1 started".to_owned()],
            export: backlog::Export::Unconfigured,
            spawned: None,
            spawn_failed: None,
            queue: Vec::new(),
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
        let plain = changed(&plain_change());
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert!(plain.body.get("error").is_none(), "{}", plain.body);

        let failed = changed(&Change {
            spawn_failed: Some("worktree busy".to_owned()),
            ..plain_change()
        });
        assert_eq!(failed.status, 500, "{}", failed.body);
        assert_eq!(failed.body["error"], "worktree busy");

        let unlinked = changed(&Change {
            spawned: Some(backlog::Started {
                unlinked: Some("item moved".to_owned()),
                ..started(1)
            }),
            ..plain_change()
        });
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
        }]);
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
        }]);
        assert_eq!(unlinked.status, 500, "{}", unlinked.body);
        assert_eq!(unlinked.body["error"], "not linked");

        let refused = analyzed(&[AnalyzeResult {
            item: 9,
            spawned: None,
            refused: Some("for you".to_owned()),
        }]);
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
            restart_when_idle(
                &writes,
                || true,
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
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !flag.load(Ordering::SeqCst),
            "the restart waits for the lock"
        );
        drop(guard);
        assert!(thread.join().unwrap(), "the replacement started");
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

    fn failed_pane() -> Pumped {
        Pumped {
            name: "demo-task".to_owned(),
            outcome: Outcome::Failed {
                error: "wmux is not running".to_owned(),
            },
        }
    }

    #[test]
    fn a_pane_that_could_not_be_opened_answers_500_on_every_spawning_route() {
        let start = changed(&Change {
            spawned: Some(backlog::Started {
                queue: vec![failed_pane()],
                ..started(1)
            }),
            ..plain_change()
        });
        assert_eq!(start.status, 500, "{}", start.body);
        assert!(
            start.body["error"]
                .as_str()
                .unwrap()
                .contains("wmux is not running"),
            "{}",
            start.body
        );
        let pumped = changed(&Change {
            queue: vec![failed_pane()],
            ..plain_change()
        });
        assert_eq!(pumped.status, 500, "an epic's pump: {}", pumped.body);
        let waiting = changed(&Change {
            queue: vec![Pumped {
                name: "demo-task".to_owned(),
                outcome: Outcome::Waiting {
                    reason: "slots full".to_owned(),
                },
            }],
            ..plain_change()
        });
        assert_eq!(
            waiting.status, 200,
            "a queued task is no failure: {}",
            waiting.body
        );
        let analyze = analyzed(&[AnalyzeResult {
            item: 4,
            spawned: Some(backlog::Started {
                queue: vec![failed_pane()],
                ..started(4)
            }),
            refused: None,
        }]);
        assert_eq!(analyze.status, 500, "{}", analyze.body);
    }

    #[test]
    fn a_write_is_answered_before_its_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let hex = writes.token().hex();
        let body = br#"{"project":"demo","text":"x"}"#;
        let written = writes.answer_held(WritePath::Add, &good(&hex), PORT, &body[..]);
        let mut held_while_answering = None;
        respond_then_release(written, |answer| {
            assert_eq!(
                answer.status, 500,
                "no config in an empty home: {}",
                answer.body
            );
            held_while_answering = Some(writes.busy());
        });
        assert_eq!(
            held_while_answering,
            Some(true),
            "the response is sent under the lock"
        );
        assert!(!writes.busy(), "and the lock is released after it");
        let refused = writes.answer_held(
            WritePath::Add,
            &WriteHeaders {
                token: None,
                ..good(&hex)
            },
            PORT,
            &body[..],
        );
        respond_then_release(refused, |answer| {
            assert_eq!(answer.status, 403, "{}", answer.body);
            assert!(!writes.busy(), "a refused write never takes the lock");
        });
    }

    #[test]
    fn answer_held_returns_the_lock_only_for_an_admitted_write() {
        let dir = tempfile::tempdir().unwrap();
        let writes = Writes::new(Token::random(), dir.path().to_path_buf());
        let hex = writes.token().hex();
        let no_token = WriteHeaders {
            token: None,
            ..good(&hex)
        };
        let (answer, held) = writes.answer_held(WritePath::Add, &no_token, PORT, &b"{}"[..]);
        assert_eq!(answer.status, 403, "{}", answer.body);
        assert!(held.is_none(), "a refused write holds no lock");
        drop(writes.hold());

        let body = br#"{"project":"demo","text":"x"}"#;
        let (answer, held) = writes.answer_held(WritePath::Add, &good(&hex), PORT, &body[..]);
        assert_eq!(
            answer.status, 500,
            "no config in an empty home: {}",
            answer.body
        );
        let held = held.unwrap();

        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let other = {
            let writes = writes.clone();
            let flag = Arc::clone(&flag);
            std::thread::spawn(move || {
                drop(writes.hold());
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            !flag.load(std::sync::atomic::Ordering::SeqCst),
            "hold blocks while the guard lives"
        );
        drop(held);
        other.join().unwrap();
        assert!(flag.load(std::sync::atomic::Ordering::SeqCst));
    }
}
