//! The dialogs of a live eval home: a `PreToolUse` hook that answers `AskUserQuestion` with what the runner hands over.
//!
//! headwork's own hook runs beside it and records the ask, or refuses the call, and its refusal wins. This one waits for
//! that ask, writes the call's questions to `<home>/answers/<session name>.asked.json`, waits for `<home>/answers/<session
//! name>` and returns the call allowed with the answers in it, so Claude Code shows no dialog. In both file names spaces and
//! the characters a file name refuses are `-` ([`file_name_of`]).

use headwork_core::names::file_name_of;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_store::{AskId, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::run::write_whole;
use super::user::{ScriptedUser, Sheet};
use crate::home::Home;
use crate::ops::hook::questions;

/// The folder of an eval home the answers to its sessions' dialogs are dropped in.
pub(super) const ANSWERS_DIR: &str = "answers";

/// The hook's time limit in the plugin, longer than any run.
pub(crate) const HOOK_TIMEOUT_S: u64 = 14_400;

/// How often the hook looks.
const POLL: Duration = Duration::from_millis(200);

/// How long the hook waits.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// For headwork's own hook to open the ask: that hook's time limit.
    pub ask: Duration,
    /// For the answer.
    pub answer: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            ask: Duration::from_secs(15),
            answer: Duration::from_secs(HOOK_TIMEOUT_S - 60),
        }
    }
}

/// What a session asks, for the runner.
#[derive(Debug, Serialize, Deserialize)]
struct Asked {
    ask: i64,
    /// The call's `questions` and `options`, as the hook got them.
    input: Value,
}

/// What the runner answers: question text to answer.
#[derive(Debug, Serialize, Deserialize)]
struct Answered {
    ask: i64,
    answers: Map<String, Value>,
}

fn asked_path(home: &Path, session: &str) -> PathBuf {
    let session = file_name_of(session);
    home.join(ANSWERS_DIR).join(format!("{session}.asked.json"))
}

fn error_path(home: &Path, session: &str) -> PathBuf {
    let session = file_name_of(session);
    home.join(ANSWERS_DIR).join(format!("{session}.error"))
}

/// Says for the runner why the hook of `session` shows no questions; the hook goes on when this cannot be written.
fn note(home: &Path, session: &str, why: &str) {
    write_whole(&error_path(home, session), why).ok();
}

fn read<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The hook: what to answer the `AskUserQuestion` call `input` of `session` with. None when headwork opened no ask for it,
/// the ask is over, or no answer comes; the call then goes its ordinary way.
///
/// # Errors
///
/// Fails when the home is not a live eval home, the session is unknown, or the store or a file cannot be read or written.
/// Once the session is known, why it failed or found no ask is left in `answers/<session name>.error`.
pub fn answer_dialog(
    home: &Home,
    session: &str,
    input: &Value,
    patience: Patience,
) -> Result<Option<Value>> {
    if !home.is_live() {
        bail!(
            "{} is not a live eval home: only there are dialogs answered",
            home.root().display()
        );
    }
    let empty = Value::Null;
    let call = input.get("tool_input").unwrap_or(&empty);
    let asked = questions(call);
    if asked.is_empty() {
        return Ok(None);
    }
    let store = home.open_store()?;
    let (row, _) = store
        .session(session)?
        .with_context(|| format!("session {session} is not in the store"))?;
    let answered = answer_asked(home.root(), &store, session, &row.rc_name, call, patience);
    if let Err(error) = &answered {
        note(home.root(), &row.rc_name, &format!("{error:#}"));
    }
    answered
}

/// [`answer_dialog`] once the session is known as `name`.
fn answer_asked(
    home: &Path,
    store: &Store,
    session: &str,
    name: &str,
    call: &Value,
    patience: Patience,
) -> Result<Option<Value>> {
    let asked = questions(call);
    let Some((first, _, _)) = asked.first() else {
        return Ok(None);
    };
    let Some(ask) = opened(store, session, first, patience.ask)? else {
        note(
            home,
            name,
            "headwork opened no ask for its question in time",
        );
        return Ok(None);
    };
    remove(&error_path(home, name))?;
    let question_file = asked_path(home, name);
    let answer_file = home.join(ANSWERS_DIR).join(file_name_of(name));
    write_whole(
        &question_file,
        &serde_json::to_string(&Asked {
            ask: ask.0,
            input: call.clone(),
        })?,
    )?;
    let deadline = Instant::now() + patience.answer;
    let answers = loop {
        if let Some(found) = read::<Answered>(&answer_file) {
            remove(&answer_file)?;
            if found.ask == ask.0 {
                break Some(found.answers);
            }
        }
        if Instant::now() >= deadline || store.open_ask_of(session)? != Some(ask) {
            break None;
        }
        std::thread::sleep(POLL);
    };
    remove(&question_file)?;
    Ok(answers.map(|answers| {
        let mut updated = call.clone();
        updated["answers"] = Value::Object(answers);
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "allow",
                "updatedInput": updated,
            }
        })
    }))
}

/// The open ask of `session` that holds the question `first`, waited for up to `patience`.
fn opened(store: &Store, session: &str, first: &str, patience: Duration) -> Result<Option<AskId>> {
    let deadline = Instant::now() + patience;
    loop {
        if let Some(id) = store.open_ask_of(session)?
            && store
                .ask(id)?
                .is_some_and(|ask| ask.question.starts_with(first))
        {
            return Ok(Some(id));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

/// The runner's side: the dialogs `answer` refused, which wait for their session's hook to say what it asks.
#[derive(Debug, Default)]
pub(super) struct Dialogs {
    pending: Vec<(i64, String)>,
}

impl Dialogs {
    /// Answers the ask `ask` of `session` once its hook has written the questions.
    pub(super) fn expect(&mut self, ask: i64, session: String) {
        self.pending.push((ask, session));
    }

    /// A mark for each dialog still waited for, with why its hook gave up when it said.
    pub(super) fn unanswered(&self, home: &Path) -> Vec<String> {
        self.pending
            .iter()
            .map(|(ask, session)| {
                let why = std::fs::read_to_string(error_path(home, session))
                    .unwrap_or_else(|_| "its hook wrote no questions".to_owned());
                format!("the dialog of ask {ask} in session {session} was never answered: {why}")
            })
            .collect()
    }

    /// Hands over the answers of every dialog whose questions are written: the sheet's, for each question of the call. The
    /// first question is marked by the ask itself, the others here.
    pub(super) fn settle(
        &mut self,
        home: &Path,
        sheet: &Sheet,
        user: &mut ScriptedUser<'_>,
    ) -> Result<()> {
        let mut left = Vec::new();
        for (ask, session) in self.pending.drain(..) {
            let Some(asked) =
                read::<Asked>(&asked_path(home, &session)).filter(|asked| asked.ask == ask)
            else {
                left.push((ask, session));
                continue;
            };
            let mut answers = Map::new();
            for (at, (question, _, options)) in questions(&asked.input).into_iter().enumerate() {
                let choice = sheet.choose(&question, &options);
                if at > 0 && choice.unexpected {
                    user.mark(format!("unexpected: {question}"));
                }
                answers.insert(question, Value::String(choice.answer.unwrap_or_default()));
            }
            write_whole(
                &home.join(ANSWERS_DIR).join(file_name_of(&session)),
                &serde_json::to_string(&Answered { ask, answers })?,
            )?;
        }
        self.pending = left;
        Ok(())
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn a_hook_that_finds_no_ask_or_fails_says_why() {
        let dir = tempdir();
        let store = Store::open(&dir.path().join("state.db")).unwrap();
        let call = json!({ "questions": [{ "question": "Go?", "options": [{ "label": "Yes" }] }] });
        let patience = Patience {
            ask: Duration::ZERO,
            answer: Duration::ZERO,
        };
        let said = answer_asked(dir.path(), &store, "s-1", "app-x", &call, patience).unwrap();
        assert_eq!(said, None);
        let why = std::fs::read_to_string(error_path(dir.path(), "app-x")).unwrap();
        assert!(why.contains("opened no ask"), "{why}");
    }
}
