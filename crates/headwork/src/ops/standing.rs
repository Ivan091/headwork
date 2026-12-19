//! The user's release of a standing session (a `keep` task): clears its `keep`, logged `keep-cleared` with how the
//! user released it, then, for `headwork close` and `task_close`, runs the ordinary checked close.
//!
//! Only the user releases one: from a plain terminal (`headwork close <name>`), through the console or the desk after
//! the user's go (`task_close`), or by typing `release` in the task's tab. A worker, the Stop hook and the tick never
//! do; a worker's close of its own standing session is refused. A release whose close the checks refuse (an open pull
//! request, an ask, a job, a live part) leaves `keep` cleared: the session's rules give it `Closing yourself` back and
//! it finishes with `done`.

use anyhow::Result;
use headwork_adapters::git::GitHost;
use headwork_core::Actor;
use headwork_store::{Store, TaskId};

use super::Env;
use super::close::{CloseGoBy, CloseReport, OwnExit, begin_checked_close, end_closing};
use super::refusal::Refusal;

/// How the user released a standing session, as the `keep-cleared` event records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseVia {
    /// `headwork close <name>` from a plain terminal.
    Cli,
    /// The console's `task_close`, after the user's go.
    Console,
    /// The desk's `task_close`, after the user's go.
    Desk,
    /// The user typed `release` in the task's tab.
    Tab,
}

impl ReleaseVia {
    /// The word the event records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Console => "console",
            Self::Desk => "desk",
            Self::Tab => "tab",
        }
    }

    /// How a `task_close` by `actor` released it: the desk's own, else the console's.
    #[must_use]
    pub const fn of_action(actor: Actor) -> Self {
        match actor {
            Actor::Desk => Self::Desk,
            Actor::Console | Actor::User | Actor::Worker | Actor::Hook | Actor::Tick => {
                Self::Console
            }
        }
    }
}

/// Whether `actor` may release a standing session: the user, or the console or desk acting on the user's go.
const fn may_release(actor: Actor) -> bool {
    matches!(actor, Actor::User | Actor::Console | Actor::Desk)
}

/// Clears the `keep` of task `id` for the user. Returns whether it was set.
///
/// # Errors
///
/// Fails with a guard refusal when `actor` is not the user, the console or the desk, or when the store fails.
pub fn release(store: &mut Store, actor: Actor, id: TaskId, via: ReleaseVia) -> Result<bool> {
    if !may_release(actor) {
        return Err(Refusal::guard(headwork_core::Refusal::KeepTask.to_string()).into());
    }
    Ok(store.clear_task_keep(id, via.as_str(), actor)?)
}

/// The user's close of a standing session: [`release`], then the ordinary checked close, the user's close counting as a
/// lead's go.
///
/// # Errors
///
/// Fails as [`release`] does; when the checked close refuses, fails with a refusal that says `keep` is cleared and the
/// worker now finishes with `done`; also when the store, the host or the git host fails.
pub fn release_and_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    via: ReleaseVia,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    let name = store.task(id)?.name.to_string();
    release(store, env.actor, id, via)?;
    if let Err(error) = begin_checked_close(store, env, git, id, CloseGoBy::User) {
        return Err(Refusal::wrong_state(format!(
            "{name} is released: keep is cleared, so its session gets `Closing yourself` back and finishes with `done`; \
             the checked close refused for now: {error:#}. `headwork close {name}` once more closes it without the checks"
        ))
        .into());
    }
    end_closing(store, env, id, own_session, OwnExit::Detached)
}
