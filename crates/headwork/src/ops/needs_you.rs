//! Carries out the user's answer to a question of headwork's own (`headwork_core::needs_you`): reopen, start again, close,
//! end and close, or leave the task.

use std::fmt::Write as _;

use anyhow::Result;
use headwork_core::TaskState;
use headwork_core::needs_you::{Choice, Reason, Topic};
use headwork_store::{NeedsYouAsk, Store, StoredAsk, SupersedeReason, Task, TaskId};

use super::Env;
use super::close::{CloseReport, close, finish};
use super::refusal::Refusal;
use super::{resume_backlog, session_procs};

/// What carrying an answer out did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Carried {
    /// What headwork did, in words; none when the user leaves the task as it is.
    pub did: Option<String>,
    /// The close it ran, when it ran one.
    pub close: Option<CloseReport>,
}

/// Whether the situation `topic` names is still the one the task, or the error, is in.
///
/// # Errors
///
/// Fails when the store fails.
pub fn still_stands(store: &Store, topic: &Topic, task: Option<&Task>) -> Result<bool> {
    if topic.reason == Reason::Error {
        for mark in &topic.marks {
            if store.finding_open(*mark)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    let Some(task) = task else {
        return Ok(false);
    };
    Ok(store
        .transition_event_id(task.id, task.state)?
        .is_some_and(|mark| topic.marks == [mark]))
}

/// Refuses the answer to an ask whose situation is over, and takes the ask away.
///
/// # Errors
///
/// Refused when it is over; fails when the store fails.
pub fn refuse_when_over(
    store: &mut Store,
    env: &Env<'_>,
    ask: &StoredAsk,
    topic: &Topic,
    task: Option<&Task>,
) -> Result<()> {
    if still_stands(store, topic, task)? {
        return Ok(());
    }
    store.supersede_ask(ask.id, ask.task, env.actor, SupersedeReason::QuestionGone)?;
    let now = task.map_or_else(
        || "the error is gone".to_owned(),
        |task| format!("{} is {} now", task.name, task.state),
    );
    Err(Refusal::wrong_state(format!("ask {} is over: {now}; nothing was done", ask.id.0)).into())
}

/// The item whose lost task `task` is, when `backlog retry` can start it again: a plain item, and the task was not its analyzer.
///
/// # Errors
///
/// Fails when the store fails.
pub fn item_to_start_again(store: &Store, task: TaskId) -> Result<Option<i64>> {
    for lost in store.items_lost_since(0)? {
        if lost.old_task == Some(task)
            && store.backlog_item(lost.item)?.parent.is_none()
            && !store.is_analyzer(lost.item, task)?
        {
            return Ok(Some(lost.item));
        }
    }
    Ok(None)
}

/// Carries `choice` out on the ask's task.
///
/// # Errors
///
/// Fails with what stopped it; the caller then lets the ask wait again.
pub fn carry_out(
    store: &mut Store,
    env: &Env<'_>,
    task: Option<&Task>,
    choice: Choice,
) -> Result<Carried> {
    let named = || {
        task.ok_or_else(|| {
            anyhow::Error::new(Refusal::wrong_state("the ask names no task".to_owned()))
        })
    };
    match choice {
        Choice::Leave | Choice::Tomorrow => Ok(Carried::default()),
        Choice::Reopen => {
            let task = named()?;
            resume_backlog::reopen(store, env, task, &task.name.to_string())?;
            Ok(did(format!("{} runs in a new session", task.name)))
        }
        Choice::StartAgain => start_again(store, env, named()?),
        Choice::Close => closed(close(store, env, named()?.id, None)?),
        Choice::EndAndClose => {
            let task = named()?;
            if let Some(session) = store.session_of(task.id)? {
                let ended = session_procs::end_all(env.home, &session)?;
                ended.log(store, env.actor, Some(task.id), &session.id)?;
            }
            closed(finish(store, env, task.id)?)
        }
    }
}

const fn did(text: String) -> Carried {
    Carried {
        did: Some(text),
        close: None,
    }
}

/// A close that did not get to its end is no success: the ask waits again with what holds it.
fn closed(report: CloseReport) -> Result<Carried> {
    if report.state == TaskState::Closing
        && let Some(pending) = &report.pending
    {
        return Err(
            Refusal::wrong_state(format!("{} is still closing: {pending}", report.name)).into(),
        );
    }
    Ok(Carried {
        did: Some(format!("{} is {}", report.name, report.state)),
        close: Some(report),
    })
}

/// Starts the item of a failed task again as a new task, then closes the failed one, which nothing else would.
fn start_again(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<Carried> {
    let item = item_to_start_again(store, task.id)?.ok_or_else(|| {
        Refusal::wrong_state(format!(
            "no backlog item waits for {} to start again",
            task.name
        ))
    })?;
    let retried = resume_backlog::retry(store, env, item)?;
    let mut text = retried.text().trim_end().to_owned();
    let close = match close(store, env, task.id, None) {
        Ok(report) => Some(report),
        Err(error) => {
            let _ = write!(text, "; {} is not closed: {error:#}", task.name);
            None
        }
    };
    Ok(Carried {
        did: Some(text),
        close,
    })
}

/// The question as a notification and `headwork control` show it: the question, its options and how to answer without a desk.
#[must_use]
pub fn notice(ask: &NeedsYouAsk) -> String {
    let choices = ask
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| format!("{} {option}", index + 1))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} {choices}. Answer in the desk or with `headwork answer {} <number>`.",
        ask.question, ask.id.0
    )
}
