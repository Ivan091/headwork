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
//! Each write opens the store writable for that call and runs the same `ops::backlog` function as the CLI, actor user, then
//! logs a [`EVENT_DASH_WRITE`] event naming the action, the items and the outcome. No route reaches a task operation
//! other than through those ops (a start's spawn, a cancel's drop of the item's own task).

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_core::Actor;
use headwork_store::{ItemShape, Store};
use serde::{Deserialize, Serialize};

use super::Env;
use super::backlog::{self, AddRequest, AnalyzeResult, Change};
use crate::home::Home;

/// The header that carries the token.
pub const TOKEN_HEADER: &str = "X-Headwork-Token";

/// The environment variable a starting `headwork dash` takes its token from, as 64 hex digits.
///
/// The caller that opens the page sets it, and so does the server an update replaces; a fresh token is made when it is
/// unset or does not parse.
pub const TOKEN_VAR: &str = "HEADWORK_DASH_TOKEN";

/// The file in the home folder that holds the running server's token, so `headwork dash --open` can open a writable page
/// of a server already running.
pub const TOKEN_FILE: &str = "dash-token";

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

    /// The token from [`TOKEN_VAR`], else a fresh one.
    #[must_use]
    pub fn from_env_or_random() -> Self {
        std::env::var(TOKEN_VAR)
            .ok()
            .and_then(|text| Self::parse(text.trim()))
            .unwrap_or_else(Self::random)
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

/// Writes the token to [`TOKEN_FILE`] in `home`.
///
/// # Errors
///
/// Fails when the file cannot be written.
pub fn save_token(home: &Path, token: &Token) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("creating {}", home.display()))?;
    let file = home.join(TOKEN_FILE);
    std::fs::write(&file, token.hex()).with_context(|| format!("writing {}", file.display()))
}

/// The token in [`TOKEN_FILE`] in `home`, when it holds one.
#[must_use]
pub fn saved_token(home: &Path) -> Option<Token> {
    std::fs::read_to_string(home.join(TOKEN_FILE))
        .ok()
        .and_then(|text| Token::parse(text.trim()))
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
    /// `POST /api/items/<id>/<verb>`.
    Item {
        /// The item.
        id: i64,
        /// What to do with it.
        verb: ItemVerb,
    },
}

/// What a write does with one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemVerb {
    /// The user's start: the unblock of an analysis under review, else `backlog start` (an idea never analyzed is
    /// refused by the guard).
    Start,
    /// Analyze it again with the user's note and answers.
    Reanalyze,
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
            Self::Reanalyze => "reanalyze",
            Self::Later => "later",
            Self::Retry => "retry",
            Self::Unblock => "unblock",
            Self::Reopen => "reopen",
        }
    }

    fn of(word: &str) -> Option<Self> {
        [
            Self::Start,
            Self::Reanalyze,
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
        Some(Self::Item {
            id,
            verb: ItemVerb::of(verb)?,
        })
    }

    const fn action(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Analyze => "analyze",
            Self::Cancel => "cancel",
            Self::Item { verb, .. } => verb.word(),
        }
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
            "a write needs the page's token (X-Headwork-Token); open the address `headwork dash` printed",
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
        /// Start, later, retry, unblock or reopen.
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
            WritePath::Item {
                id,
                verb: ItemVerb::Reanalyze,
            } => {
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

/// What a write answers: its HTTP status (200 done, 409 refused by the guard or an op) and its JSON body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The body.
    pub body: serde_json::Value,
}

/// Runs `action` through the backlog ops with `env` (actor user), then logs [`EVENT_DASH_WRITE`].
///
/// A write over several items answers 200 when at least one was done; each item's own refusal is in its outcome.
#[must_use]
pub fn run(store: &mut Store, env: &Env<'_>, action: &WriteAction, path: WritePath) -> WriteAnswer {
    let outcome = act(store, env, action);
    let (status, mut body) = match outcome {
        Ok(answer) => (answer.status, answer.body),
        Err(error) => (409, serde_json::json!({ "error": format!("{error:#}") })),
    };
    let mut event = serde_json::json!({
        "action": path.action(),
        "items": action.items(),
        "status": status,
    });
    if let Some(error) = body.get("error") {
        event["error"] = error.clone();
    }
    if let Err(error) = store.append_event(Actor::User, None, None, EVENT_DASH_WRITE, &event) {
        body["audit_failed"] = serde_json::Value::String(error.to_string());
    }
    WriteAnswer { status, body }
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
        WriteAction::Item { id, verb } => {
            let id = *id;
            let change = match verb {
                ItemVerb::Start if store.analysis_blocked(id)? => backlog::unblock(store, env, id)?,
                ItemVerb::Start => backlog::start(store, env, id)?,
                ItemVerb::Later => backlog::later(store, env, id)?,
                ItemVerb::Retry => backlog::retry(store, env, id)?,
                ItemVerb::Unblock => backlog::unblock(store, env, id)?,
                ItemVerb::Reopen => backlog::reopen(store, env, id)?,
                ItemVerb::Reanalyze => {
                    let results = backlog::analyze(store, env, &[id], None)?;
                    return Ok(analyzed(&results));
                }
            };
            done(&change)
        }
    }
}

fn analyzed(results: &[AnalyzeResult]) -> WriteAnswer {
    let any = results.iter().any(|result| result.spawned.is_some());
    WriteAnswer {
        status: if any { 200 } else { 409 },
        body: serde_json::json!({ "results": results }),
    }
}

fn done(value: &impl Serialize) -> Result<WriteAnswer> {
    Ok(WriteAnswer {
        status: 200,
        body: serde_json::to_value(value)?,
    })
}

/// What the server needs to run writes: the token and the home folder whose store and config each write opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writes {
    /// The per-run token.
    pub token: Token,
    /// The home folder.
    pub home: PathBuf,
}

impl Writes {
    /// Answers a `POST` to `path`: admits it by `headers`, reads and parses the body, opens the home's config and store
    /// writable, and runs it as the user.
    #[must_use]
    pub fn answer(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> WriteAnswer {
        match self.try_answer(path, headers, port, body) {
            Ok(answer) => answer,
            Err(refused) => WriteAnswer {
                status: refused.status,
                body: serde_json::json!({ "error": refused.message }),
            },
        }
    }

    fn try_answer(
        &self,
        path: WritePath,
        headers: &WriteHeaders<'_>,
        port: u16,
        body: impl Read,
    ) -> Result<WriteAnswer, Refused> {
        admit(headers, port, &self.token)?;
        let body = read_body(body)?;
        let action = WriteAction::parse(path, &body)?;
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
        Ok(run(&mut store, &env, &action, path))
    }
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
                Some(WritePath::Item {
                    id: 12,
                    verb: ItemVerb::Reanalyze,
                }),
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
        let again = WritePath::Item {
            id: 5,
            verb: ItemVerb::Reanalyze,
        };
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
    fn a_saved_token_is_read_back_and_a_missing_one_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(saved_token(dir.path()), None, "none yet");
        let token = Token::random();
        save_token(dir.path(), &token).unwrap();
        assert_eq!(saved_token(dir.path()), Some(token), "read back");
    }
}
