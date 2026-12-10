//! The dispatch pause (`docs/decisions/2026-12-10-dispatch-pause.md`): the predicate the runners and the tick read, the
//! refusal of a user start, and the `headwork dispatch` commands.

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::{Actor, MachineMode};
use headwork_store::{DispatchChange, Store};
use serde_json::json;

use super::Env;
use super::refusal::Refusal;
use super::spawn::{Pumped, pump};

/// How long dispatch may stay paused before the tick raises a finding, in days.
pub const PAUSE_FINDING_DAYS: i64 = 7;

/// Whether new work may start now: the machine is in normal mode and dispatch is running. The item, epic and analysis
/// runners and the tick's auto-resumes stop when it is false.
///
/// # Errors
///
/// Returns a read error.
pub fn may_dispatch(store: &Store) -> Result<bool> {
    Ok(store.machine_mode()? == MachineMode::Normal && store.dispatch()?.is_running())
}

/// Refuses a user's start while dispatch is paused, unless the store handle carries the user's `--despite-pause`.
///
/// # Errors
///
/// A guard [`Refusal`] naming the pause (`since`, `by`, the note) and `headwork dispatch resume`.
pub fn refuse_while_paused(store: &Store) -> Result<()> {
    if store.despite_pause() {
        return Ok(());
    }
    store.dispatch()?.refusal().map_or(Ok(()), |text| {
        Err(Refusal::guard(format!("{text}, or pass --despite-pause to start this one")).into())
    })
}

/// `headwork dispatch [status]`: the switch and what it holds back.
///
/// # Errors
///
/// Returns a read error.
pub fn status(store: &Store, json_out: bool) -> Result<String> {
    let dispatch = store.dispatch()?;
    let waiting = store.dispatch_waiting()?;
    if json_out {
        return Ok(format!(
            "{}\n",
            serde_json::to_string_pretty(&json!({ "dispatch": dispatch, "waiting": waiting }))?
        ));
    }
    let Some(line) = dispatch.line() else {
        return Ok("dispatch running\n".to_owned());
    };
    Ok(format!(
        "{line}\n{} queued task(s) and {} go-marked item(s) wait for `headwork dispatch resume`\n",
        waiting.queued, waiting.go_marked
    ))
}

/// `headwork dispatch pause [--note N]`.
///
/// # Errors
///
/// Returns the store's error.
pub fn pause(store: &mut Store, note: Option<&str>, actor: Actor) -> Result<String> {
    let change = store.pause_dispatch(note, actor)?;
    let line = store.dispatch()?.line().unwrap_or_default();
    Ok(match change {
        DispatchChange::NoteUpdated => {
            format!("dispatch was paused already; note updated\n{line}\n")
        }
        DispatchChange::Changed | DispatchChange::Unchanged => format!("{line}\n"),
    })
}

/// What `headwork dispatch resume` did.
#[derive(Debug)]
pub struct Resumed {
    /// The text to print.
    pub text: String,
    /// What the queue pump after the resume started or left waiting.
    pub pumped: Vec<Pumped>,
}

/// `headwork dispatch resume`: clears the pause and runs the pump once, so the queue starts in its order and the
/// runners pick up what waited, all under the usual caps. A no-op when dispatch is running.
///
/// # Errors
///
/// Returns the store's error when the switch cannot be cleared; a failed pump after it is reported in the text.
pub fn resume(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Result<Resumed> {
    match store.resume_dispatch(env.actor)? {
        DispatchChange::Unchanged => Ok(Resumed {
            text: "dispatch is running; nothing to resume\n".to_owned(),
            pumped: Vec::new(),
        }),
        DispatchChange::Changed | DispatchChange::NoteUpdated => {
            let (text, pumped) = match pump(store, env, git) {
                Ok(pumped) => ("dispatch resumed\n".to_owned(), pumped),
                Err(error) => (
                    format!(
                        "dispatch resumed, but the queue run failed: {error:#}; `headwork queue` runs it again\n"
                    ),
                    Vec::new(),
                ),
            };
            Ok(Resumed { text, pumped })
        }
    }
}

/// The paused line for the board, status and snapshot headers, none while running.
///
/// # Errors
///
/// Returns a read error.
pub fn header(store: &Store) -> Result<Option<String>> {
    Ok(store.dispatch()?.line())
}
