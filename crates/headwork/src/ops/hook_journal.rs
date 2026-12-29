//! The record of failed, timed-out, panicked and slow hook calls.
//!
//! A hook call must not depend on the database: its lock wait is longer than Claude Code's hook timeout. So the hook process
//! appends one JSON line per failure to `hook-failures.jsonl` in the home, and the tick's `hooks` stage turns the lines into
//! `hook-failed` and `hook-slow` events (`docs/internals.md`, "Hook failures").

use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, Once, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use headwork_core::Actor;
use headwork_core::hook_event::TIMED_OUT;
use headwork_store::{Store, TaskId};
use serde::Serialize;
use serde_json::{Value, json};

use super::hook::{HookEvent, HookReply};
use crate::version;

/// The journal the hook process appends to.
pub const JOURNAL_FILE: &str = "hook-failures.jsonl";

/// The journal while the tick reads it.
pub const INGESTING_FILE: &str = "hook-failures.ingesting.jsonl";

/// The event of a failed hook call.
pub const EVENT_HOOK_FAILED: &str = "hook-failed";

/// The event of a hook call that succeeded but took more than half its timeout.
pub const EVENT_HOOK_SLOW: &str = "hook-slow";

/// The event that counts the journal lines one tick left out.
pub const EVENT_HOOK_CAPPED: &str = "hook-journal-capped";

/// The most journal lines one tick turns into events.
pub const INGEST_CAP: usize = 200;

/// The most characters of an error the journal keeps.
pub const ERROR_CHARS: usize = 500;

/// The kind of a malformed journal line.
pub const KIND_UNREADABLE: &str = "unreadable";

/// How a hook call went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureKind {
    /// The answer returned an error.
    Error,
    /// The answer did not finish before its deadline.
    Timeout,
    /// The answer panicked.
    Panic,
    /// The answer succeeded after more than half the plugin timeout.
    Slow,
}

/// One journal line.
#[derive(Debug, Clone, Serialize)]
pub struct JournalLine {
    /// When, as UTC `YYYY-MM-DDTHH:MM:SSZ`.
    pub at: String,
    /// How it went wrong.
    pub kind: FailureKind,
    /// The hook event, Claude's name.
    pub event: &'static str,
    /// `HEADWORK_SESSION`.
    pub session: String,
    /// The tool of a tool hook, when the input parsed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// What went wrong, cut to [`ERROR_CHARS`].
    pub error: String,
    /// Milliseconds since the hook started.
    pub elapsed_ms: u64,
    /// The build's version.
    pub version: String,
    /// The build's commit, `dev` for a build the release workflow did not make.
    pub commit: String,
}

/// The seconds Claude Code gives each hook, as `plugin/hooks/hooks.json` states.
#[must_use]
pub const fn plugin_timeout_s(event: HookEvent) -> u64 {
    match event {
        HookEvent::SessionEnd => 5,
        HookEvent::SessionStart
        | HookEvent::SessionRules
        | HookEvent::SessionContext
        | HookEvent::UserPromptSubmit
        | HookEvent::PreToolUse
        | HookEvent::PostToolUse
        | HookEvent::Stop => 15,
    }
}

/// The seconds a hook waits for its own answer before it gives up: the plugin timeout minus a margin.
#[must_use]
pub const fn deadline_s(event: HookEvent) -> u64 {
    match event {
        HookEvent::SessionEnd => 4,
        HookEvent::SessionStart
        | HookEvent::SessionRules
        | HookEvent::SessionContext
        | HookEvent::UserPromptSubmit
        | HookEvent::PreToolUse
        | HookEvent::PostToolUse
        | HookEvent::Stop => 13,
    }
}

/// When a hook gives up and when a success counts as slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The wait for the answer.
    pub deadline: Duration,
    /// A success slower than this is journaled.
    pub slow_after: Duration,
}

impl Limits {
    /// The limits of `event`: the self-deadline, and half the plugin timeout.
    #[must_use]
    pub const fn of(event: HookEvent) -> Self {
        Self {
            deadline: Duration::from_secs(deadline_s(event)),
            slow_after: Duration::from_millis(plugin_timeout_s(event) * 500),
        }
    }
}

/// What one hook call knows about itself, for its journal line.
#[derive(Debug)]
pub struct Call {
    root: PathBuf,
    event: HookEvent,
    session: String,
    started: Instant,
    tool: Mutex<Option<String>>,
    allowed: AtomicBool,
}

impl Call {
    /// A call of `event` for `session`, journaling under `root`.
    #[must_use]
    pub fn new(root: PathBuf, event: HookEvent, session: &str) -> Self {
        Self {
            root,
            event,
            session: session.to_owned(),
            started: Instant::now(),
            tool: Mutex::new(None),
            allowed: AtomicBool::new(false),
        }
    }

    /// Set once the guard has allowed the call and only what follows from it is left, such as showing a stored question: from
    /// then on a deadline no longer refuses.
    #[must_use]
    pub const fn allowed(&self) -> &AtomicBool {
        &self.allowed
    }

    /// Notes the tool the hook input names.
    pub fn note_input(&self, input: &Value) {
        if matches!(self.event, HookEvent::PreToolUse | HookEvent::PostToolUse)
            && let Some(name) = input.get("tool_name").and_then(Value::as_str)
        {
            *self.tool.lock().unwrap_or_else(PoisonError::into_inner) = Some(name.to_owned());
        }
    }

    fn journal(&self, kind: FailureKind, error: &str) {
        let line = JournalLine {
            at: utc_now(),
            kind,
            event: self.event.claude_name(),
            session: self.session.clone(),
            tool: self
                .tool
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            error: error.chars().take(ERROR_CHARS).collect(),
            elapsed_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            version: version::number().to_owned(),
            commit: version::commit().unwrap_or("dev").to_owned(),
        };
        drop(append(&self.root, &line));
    }
}

/// Appends `line` to the journal under `root`: one write, flushed and closed.
///
/// # Errors
///
/// Fails when the line cannot be written.
pub fn append(root: &Path, line: &JournalLine) -> Result<()> {
    let mut text = serde_json::to_string(line)?;
    text.push('\n');
    std::fs::create_dir_all(root)?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(JOURNAL_FILE))?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    Ok(())
}

/// The folder the hook journals in: `$HEADWORK_HOME`, else the default home.
#[must_use]
pub fn journal_root() -> Option<PathBuf> {
    std::env::var_os(crate::home::HOME_VAR)
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|dir| dir.join(".headwork")))
}

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Makes a panic remember its message and location on its own thread, then runs the hook that was there.
pub fn install_panic_recorder() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let place = info
                .location()
                .map_or_else(String::new, |at| format!(" at {}:{}", at.file(), at.line()));
            let message = payload_text(info.payload());
            LAST_PANIC.with(|slot| *slot.borrow_mut() = Some(format!("{message}{place}")));
            previous(info);
        }));
    });
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_owned())
}

/// Why a hook call has no answer.
#[derive(Debug, thiserror::Error)]
pub enum Unanswered {
    /// The answer returned an error.
    #[error("{0:#}")]
    Error(anyhow::Error),
    /// The answer did not finish within this many milliseconds.
    #[error("{TIMED_OUT} {0} ms")]
    Timeout(u128),
    /// The answer panicked, with this message.
    #[error("panicked: {0}")]
    Panic(String),
}

impl Unanswered {
    /// The exit code of a call of `event` left without an answer: 2, which refuses the call, for a tool call that ran out
    /// of time or, over an eval home, failed in any way; else 1, which Claude Code shows and passes over.
    #[must_use]
    pub const fn exit(&self, event: HookEvent, over_eval_home: bool) -> u8 {
        if matches!(event, HookEvent::PreToolUse)
            && (over_eval_home || matches!(self, Self::Timeout(_)))
        {
            2
        } else {
            1
        }
    }

    /// What the model is told: the failure, and for a refusal that only the clock made, to try again.
    #[must_use]
    pub fn told(&self, event: HookEvent) -> String {
        let again = if matches!((self, event), (Self::Timeout(_), HookEvent::PreToolUse)) {
            "; the guard did not answer, run it again"
        } else {
            ""
        };
        format!("headwork hook {}: {self}{again}", event.claude_name())
    }
}

enum Done {
    Answer(Result<HookReply>),
    Panic(String),
}

/// Runs `answer` on a worker thread and waits at most `limits.deadline` for it.
///
/// A failure, a timeout, a panic and a slow success are journaled; the caller still gets the failure, and
/// [`Unanswered::exit`] says whether the call goes on. A call already allowed ([`Call::allowed`]) goes on at the deadline.
///
/// # Errors
///
/// Returns why there is no answer: its error, the time that ran out or its panic.
pub fn guard<F>(
    call: &Arc<Call>,
    limits: Limits,
    answer: F,
) -> std::result::Result<HookReply, Unanswered>
where
    F: FnOnce(&Call) -> Result<HookReply> + Send + 'static,
{
    install_panic_recorder();
    let (sender, receiver) = mpsc::channel();
    let worker = Arc::clone(call);
    std::thread::spawn(move || {
        let done = match std::panic::catch_unwind(AssertUnwindSafe(|| answer(&worker))) {
            Ok(result) => Done::Answer(result),
            Err(payload) => Done::Panic(
                LAST_PANIC
                    .with(|slot| slot.borrow_mut().take())
                    .unwrap_or_else(|| payload_text(payload.as_ref())),
            ),
        };
        drop(sender.send(done));
    });
    match receiver.recv_timeout(limits.deadline) {
        Ok(Done::Answer(Ok(reply))) => {
            if call.started.elapsed() > limits.slow_after {
                call.journal(FailureKind::Slow, "");
            }
            Ok(reply)
        }
        Ok(Done::Answer(Err(error))) => {
            call.journal(FailureKind::Error, &format!("{error:#}"));
            Err(Unanswered::Error(error))
        }
        Ok(Done::Panic(text)) => {
            call.journal(FailureKind::Panic, &text);
            Err(Unanswered::Panic(text))
        }
        Err(RecvTimeoutError::Timeout) => {
            let ms = limits.deadline.as_millis();
            if call.allowed.load(Ordering::Acquire) {
                call.journal(
                    FailureKind::Slow,
                    &format!("allowed; what follows did not end within {ms} ms"),
                );
                return Ok(HookReply::default());
            }
            call.journal(FailureKind::Timeout, &format!("no answer within {ms} ms"));
            Err(Unanswered::Timeout(ms))
        }
        Err(RecvTimeoutError::Disconnected) => {
            let text = "the worker ended without an answer";
            call.journal(FailureKind::Panic, text);
            Err(Unanswered::Panic(text.to_owned()))
        }
    }
}

/// What one tick's ingest did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ingested {
    /// Events written.
    pub events: usize,
    /// Lines left out past the cap.
    pub capped: usize,
}

/// Turns the journal under `root` into events.
///
/// A leftover `.ingesting` file goes first, then the journal itself, renamed so the hook side never meets a file
/// being read. At most [`INGEST_CAP`] events; the rest is counted in one summarising event.
///
/// # Errors
///
/// Fails when the store or a file read fails; the file stays for the next tick.
pub fn ingest(store: &Store, root: &Path) -> Result<Ingested> {
    let mut done = Ingested::default();
    let ingesting = root.join(INGESTING_FILE);
    let journal = root.join(JOURNAL_FILE);
    if !ingesting.exists() && journal.exists() && std::fs::rename(&journal, &ingesting).is_err() {
        return Ok(done);
    }
    if ingesting.exists() {
        let text = std::fs::read_to_string(&ingesting)?;
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        for (index, line) in lines.iter().enumerate() {
            if done.events >= INGEST_CAP {
                done.capped += 1;
                continue;
            }
            if let Err(error) = write_event(store, line) {
                let rest = lines[index..].join("\n") + "\n";
                drop(std::fs::write(&ingesting, rest));
                return Err(error);
            }
            done.events += 1;
        }
        if done.capped > 0 {
            store.append_event(
                Actor::Hook,
                None,
                None,
                EVENT_HOOK_CAPPED,
                &json!({ "count": done.capped }),
            )?;
        }
        std::fs::remove_file(&ingesting)?;
    }
    Ok(done)
}

fn write_event(store: &Store, line: &str) -> Result<()> {
    let parsed = serde_json::from_str::<Value>(line)
        .ok()
        .filter(|value| value.get("kind").and_then(Value::as_str).is_some());
    let (event, data) = match parsed {
        Some(data) if data["kind"] == "slow" => (EVENT_HOOK_SLOW, data),
        Some(data) => (EVENT_HOOK_FAILED, data),
        None => (
            EVENT_HOOK_FAILED,
            json!({ "kind": KIND_UNREADABLE, "error": line.chars().take(ERROR_CHARS).collect::<String>() }),
        ),
    };
    let session = data.get("session").and_then(Value::as_str);
    let task: Option<TaskId> = session.and_then(|id| {
        store
            .hook_session(id)
            .ok()
            .flatten()
            .and_then(|row| row.task_id)
    });
    store.append_event(Actor::Hook, task, session, event, &data)?;
    Ok(())
}

/// How many lines wait in the journal and in a leftover `.ingesting` file.
#[must_use]
pub fn waiting_lines(root: &Path) -> usize {
    [JOURNAL_FILE, INGESTING_FILE]
        .iter()
        .filter_map(|name| std::fs::read_to_string(root.join(name)).ok())
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .sum()
}

/// A count of `hook-failed` events by hook event and kind, newest error and build, for the finding and the doctor check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FailureSummary {
    /// How many events.
    pub total: usize,
    /// Counts by `<event> <kind>`.
    pub by_kind: std::collections::BTreeMap<String, usize>,
    /// The newest event's hook event.
    pub newest_event: String,
    /// The newest event's kind.
    pub newest_kind: String,
    /// The newest event's build version.
    pub newest_version: String,
    /// The newest event's error.
    pub newest_error: String,
}

impl FailureSummary {
    /// Summarises events oldest first.
    #[must_use]
    pub fn of(events: &[headwork_store::RecentEvent]) -> Self {
        let mut summary = Self::default();
        for event in events {
            let field = |name: &str| event.data.get(name).and_then(Value::as_str).unwrap_or("?");
            summary.total += 1;
            *summary
                .by_kind
                .entry(format!("{} {}", field("event"), field("kind")))
                .or_default() += 1;
            field("event").clone_into(&mut summary.newest_event);
            field("kind").clone_into(&mut summary.newest_kind);
            field("version").clone_into(&mut summary.newest_version);
            field("error").clone_into(&mut summary.newest_error);
        }
        summary
    }

    /// The counts as `Stop error x2, PreToolUse timeout x1`.
    #[must_use]
    pub fn counts(&self) -> String {
        self.by_kind
            .iter()
            .map(|(key, count)| format!("{key} x{count}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// UTC now as `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    headwork_core::numbers::utc_seconds(secs)
}
