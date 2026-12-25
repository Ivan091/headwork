//! `answer`: the user's answer to an ask the tick raised, such as keeping or deleting a worktree the remove command
//! refused.
//!
//! An ask a session put through its `AskUserQuestion` dialog is answered in that dialog and recorded by its hook. An
//! ask the tick raised has no dialog: its session may be gone, as when a dropped task's worktree holds changes. The
//! user answers it with `headwork answer <id> <choice>`, and
//! passes on only the user's pick through its `answer` tool. Either way the answer names one of the ask's options, is
//! recorded with who gave it, and is carried out at once. An answer to a question about a task headwork cannot bring back or
//! finish (`super::needs_you`) that cannot be carried out leaves the ask waiting.

use anyhow::Result;
use headwork_core::needs_you::{Choice, Topic};
use headwork_core::{Actor, AskKind, SessionState, TaskState};
use headwork_store::{AskId, Store, StoreError, StoredAsk};
use serde::Serialize;

use super::Env;
use super::close::{CloseReport, finish};
use super::needs_you;
use super::refusal::Refusal;
use super::tick::{WORKTREE_TOPIC, carry_out_worktree_answer};

/// What an answer did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnswerReport {
    /// The ask.
    pub ask: i64,
    /// Its task, as `<project>-<slug>`.
    pub task: Option<String>,
    /// The option chosen, in full.
    pub answer: String,
    /// Who answered: the user, at the CLI or through the console.
    pub by: Actor,
    /// The close the answer let finish, when it was a closing task's worktree ask.
    pub close: Option<CloseReport>,
    /// What headwork did about a task it had asked about by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub did: Option<String>,
    /// The session that asked, when it is gone: nobody reads the answer until the resumed session looks.
    pub session_gone: Option<String>,
}

/// Answers an ask the tick raised with one of its options and carries the answer out.
///
/// `choice` is an option's number, from 1, or its text, matched whole and without regard to case.
///
/// # Errors
///
/// Fails, changing nothing, when the actor is a worker, the ask is unknown, belongs to a session's own dialog, no
/// longer waits, or `choice` names none of its options; also when the store or the close fails.
pub fn answer(store: &mut Store, env: &Env<'_>, id: AskId, choice: &str) -> Result<AnswerReport> {
    if env.actor == Actor::Worker {
        return Err(Refusal::guard(
            "a worker does not answer the tick's asks: they wait on the user",
        )
        .into());
    }
    let Some(ask) = store.ask(id)? else {
        return Err(Refusal::not_found(format!("no ask with id {}", id.0)).into());
    };
    if ask.kind == AskKind::Input {
        return Err(Refusal::wrong_state(format!(
            "ask {} waits for the user's free text: it is answered by typing in the worker's pane, not with `answer`",
            id.0
        ))
        .into());
    }
    let gone_session = gone_session_of(store, &ask)?;
    let Some(option) = chosen(&ask, choice) else {
        return Err(Refusal::bad_input(format!(
            "`{choice}` is none of the options of ask {}: {}",
            id.0,
            numbered(&ask.options)
        ))
        .into());
    };
    let topic = ask.topic.as_deref().and_then(Topic::parse);
    let before = ask.task.map(|task| store.task(task)).transpose()?;
    if let Some(topic) = &topic
        && ask.state.is_waiting()
    {
        needs_you::refuse_when_over(store, env, &ask, topic, before.as_ref())?;
    }
    match store.answer_ask(id, &option, env.actor) {
        Ok(()) => {}
        Err(error @ StoreError::AskNotWaiting { .. }) => {
            return Err(Refusal::wrong_state(error.to_string()).into());
        }
        Err(error) => return Err(error.into()),
    }
    if let (Some(_), Some(choice)) = (topic, Choice::of(&option)) {
        let carried = match needs_you::carry_out(store, env, before.as_ref(), choice) {
            Ok(carried) => carried,
            Err(error) => {
                store.restore_ask(id, env.actor, &format!("{error:#}"))?;
                return Err(error);
            }
        };
        return Ok(AnswerReport {
            ask: id.0,
            task: before.map(|task| task.name.to_string()),
            answer: option,
            by: env.actor,
            close: carried.close,
            did: carried.did,
            session_gone: None,
        });
    }
    let task = before;
    let close = match &task {
        Some(task) if ask.topic.as_deref() == Some(WORKTREE_TOPIC) => {
            carry_out_worktree_answer(store, env, task.id)?;
            if store.task(task.id)?.state == TaskState::Closing {
                Some(finish(store, env, task.id)?)
            } else {
                None
            }
        }
        Some(_) | None => None,
    };
    Ok(AnswerReport {
        ask: id.0,
        task: task.map(|task| task.name.to_string()),
        answer: option,
        by: env.actor,
        close,
        did: None,
        session_gone: gone_session,
    })
}

/// The session that asked `ask` when it is ended or gone; a refusal when the session is live or starting.
fn gone_session_of(store: &Store, ask: &StoredAsk) -> Result<Option<String>> {
    let Some(session) = &ask.session else {
        return Ok(None);
    };
    let dead = store
        .session(session)?
        .is_none_or(|(row, _)| matches!(row.state, SessionState::Ended | SessionState::Gone));
    if dead {
        return Ok(Some(session.clone()));
    }
    Err(Refusal::wrong_state(format!(
        "ask {} was asked in session {session}'s own dialog; the user answers it there",
        ask.id.0
    ))
    .into())
}

/// The option `choice` names: its number from 1, or its whole text without regard to case.
fn chosen(ask: &StoredAsk, choice: &str) -> Option<String> {
    let choice = choice.trim();
    let by_number = choice
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| ask.options.get(i));
    by_number
        .or_else(|| {
            ask.options
                .iter()
                .find(|option| option.eq_ignore_ascii_case(choice))
        })
        .cloned()
}

/// The options as `1 "…", 2 "…"`.
fn numbered(options: &[String]) -> String {
    options
        .iter()
        .enumerate()
        .map(|(i, option)| format!("{} \"{option}\"", i + 1))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use headwork_core::AskState;

    fn ask() -> StoredAsk {
        StoredAsk {
            id: AskId(3),
            task: None,
            session: None,
            topic: Some(WORKTREE_TOPIC.to_owned()),
            question: "Keep or delete?".to_owned(),
            options: vec![
                "Keep the worktree (Recommended)".to_owned(),
                "Delete it".to_owned(),
            ],
            state: AskState::Pending,
            kind: AskKind::Question,
        }
    }

    #[test]
    fn a_choice_is_a_number_or_the_whole_text() {
        let ask = ask();
        let keep = Some("Keep the worktree (Recommended)".to_owned());
        let delete = Some("Delete it".to_owned());
        assert_eq!(chosen(&ask, "1"), keep, "by number");
        assert_eq!(chosen(&ask, " 2 "), delete, "by number, trimmed");
        assert_eq!(chosen(&ask, "delete it"), delete, "by text, any case");
        assert_eq!(chosen(&ask, "Delete"), None, "a prefix names nothing");
        assert_eq!(chosen(&ask, "0"), None, "numbers start at 1");
        assert_eq!(chosen(&ask, "3"), None, "past the last option");
    }

    #[test]
    fn a_refusal_lists_the_options() {
        assert_eq!(
            numbered(&ask().options),
            "1 \"Keep the worktree (Recommended)\", 2 \"Delete it\"",
            "numbered"
        );
    }
}
