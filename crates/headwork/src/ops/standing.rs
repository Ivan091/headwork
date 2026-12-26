//! The user's making and release of a standing session (a `keep` task): clears its `keep`, logged `keep-cleared` with how the
//! user released it, then, for `headwork close` and `task_close`, closes it.
//!
//! Only the user releases one: from a plain terminal (`headwork close <name>`), through the console or the desk after
//! the user's go (`task_close`), by typing `release` in the task's tab, or by picking `Release the loop` in the ask of a
//! stopped improvement loop; the last two clear `keep` and start no close. A worker, the Stop hook and
//! the tick never do; a worker's close of its own standing session is refused. A task with a running session takes the ordinary
//! checked close: when the checks refuse (an open pull request, an ask, a job, a live part), `keep` stays cleared, the
//! session's rules give it `Closing yourself` back and it finishes with `done`. A task with no session to finish it
//! (queued, failed, interrupted, parked) closes as the user's close of any other task does.

use anyhow::Result;
use headwork_adapters::git::{GitHost, GitHostError};
use headwork_core::{Actor, CloseMode, REVIEW_KIND, TaskShape, TaskState};
use headwork_store::{Store, StoreError, Task, TaskId};

use super::Env;
use super::close::{
    CloseGoBy, CloseReport, OwnExit, begin_checked_close, close_with_git, end_closing,
};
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
    /// The user picked the release in the ask of a stopped loop.
    Ask,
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
            Self::Ask => "ask",
        }
    }

    /// How a close by `actor` releases: the user's own terminal, the console or the desk; `None` for every actor that
    /// never releases (a worker, a hook, the tick).
    #[must_use]
    pub const fn of_close(actor: Actor) -> Option<Self> {
        match actor {
            Actor::User => Some(Self::Cli),
            Actor::Console => Some(Self::Console),
            Actor::Desk => Some(Self::Desk),
            Actor::Worker | Actor::Hook | Actor::Tick => None,
        }
    }
}

/// How the user made a task a standing session, as the `keep-set` event records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepVia {
    /// `headwork backlog add|start --keep` from a plain terminal.
    Cli,
    /// The console's `backlog_add`, `backlog_start` or `task_keep`, after the user's go.
    Console,
    /// The desk's `backlog_add`, `backlog_start` or `task_keep`, after the user's go.
    Desk,
    /// The user typed `keep` in the task's tab.
    Tab,
}

impl KeepVia {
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

    /// How `actor` makes a standing session: the user's own terminal, the console or the desk; `None` for every actor
    /// that never does (a worker, a hook, the tick).
    #[must_use]
    pub const fn of_actor(actor: Actor) -> Option<Self> {
        match actor {
            Actor::User => Some(Self::Cli),
            Actor::Console => Some(Self::Console),
            Actor::Desk => Some(Self::Desk),
            Actor::Worker | Actor::Hook | Actor::Tick => None,
        }
    }
}

/// The refusal of a `keep` by an actor that is not the user.
pub const KEEP_NOT_USER: &str = "keep-not-user: only the user makes a standing session (`--keep` on `headwork backlog add|start`, \
     `keep` through the console or the desk after the user's go, or `keep` typed in the task's tab)";

/// Refuses `actor` unless it is the user, the console or the desk.
///
/// # Errors
///
/// A guard refusal naming the rule `keep-not-user`.
pub fn check_may_keep(actor: Actor) -> Result<()> {
    if KeepVia::of_actor(actor).is_none() {
        return Err(Refusal::guard(KEEP_NOT_USER).into());
    }
    Ok(())
}

/// The refusal of an improvement loop set or ended by an actor that is not the user.
pub const LOOP_NOT_USER: &str = "keep-not-user: only the user or the console sets or ends an improvement loop (`--loop` on \
     `headwork backlog add|edit` in the user's terminal, or `loop` through the console or the desk after the user's go); \
     a worker, lead, part, explorer or analyzer never does, so a loop never starts another loop";

/// As [`check_may_keep`], for setting or ending an improvement loop.
///
/// # Errors
///
/// A guard refusal naming the rule `keep-not-user`.
pub fn check_may_loop(actor: Actor) -> Result<()> {
    if KeepVia::of_actor(actor).is_none() {
        return Err(Refusal::guard(LOOP_NOT_USER).into());
    }
    Ok(())
}

/// Why `task` cannot become a standing session: it is over, it closes `silent`, or it is a part or a review task;
/// `None` when it can, a standing session included.
#[must_use]
pub fn keep_refusal(task: &Task) -> Option<String> {
    if matches!(
        task.state,
        TaskState::Closing | TaskState::Closed | TaskState::Dropped
    ) {
        return Some(format!("{} is {}", task.name, task.state));
    }
    if task.close == CloseMode::Silent {
        return Some(format!(
            "{} closes `silent`, which a standing session never does",
            task.name
        ));
    }
    if matches!(task.shape, TaskShape::Part { .. }) {
        return Some(format!(
            "{} is a part, which ends with its lead's task",
            task.name
        ));
    }
    (task.kind == REVIEW_KIND)
        .then(|| format!("{} is a review task, which ends with its review", task.name))
}

/// Sets the `keep` of task `id` for the user. Returns whether it was off.
///
/// # Errors
///
/// Fails with a guard refusal (`keep-not-user`) when `actor` is not the user, the console or the desk, as bad input when
/// [`keep_refusal`] names a reason, when `max` standing sessions already live (`0` is no cap), or when the store fails.
pub fn keep(store: &mut Store, actor: Actor, id: TaskId, via: KeepVia, max: u32) -> Result<bool> {
    check_may_keep(actor)?;
    let task = store.task(id)?;
    if let Some(reason) = keep_refusal(&task) {
        return Err(Refusal::bad_input(reason).into());
    }
    Ok(store.set_task_keep(id, via.as_str(), actor, max)?)
}

/// Whether `actor` may release a standing session: the user, or the console or desk acting on the user's go.
pub(super) const fn may_release(actor: Actor) -> bool {
    matches!(actor, Actor::User | Actor::Console | Actor::Desk)
}

fn refused() -> anyhow::Error {
    Refusal::guard(headwork_core::Refusal::KeepTask.to_string()).into()
}

/// Clears the `keep` of task `id` for the user and takes a block of its own loop off its item. Returns whether it was set.
///
/// # Errors
///
/// Fails with a guard refusal when `actor` is not the user, the console or the desk, or when the store fails.
pub fn release(store: &mut Store, actor: Actor, id: TaskId, via: ReleaseVia) -> Result<bool> {
    if !may_release(actor) {
        return Err(refused());
    }
    Ok(store.clear_task_keep(id, via.as_str(), actor)?)
}

/// The user's close of a standing session, by `env.actor`: [`release`], then the close.
///
/// A task whose session can still finish takes the ordinary checked close, the user's close counting as a lead's go; one
/// with no session (queued, failed, interrupted, parked) closes as the user's close of a plain task does.
///
/// # Errors
///
/// Fails as [`release`] does. When the checked close refuses, fails with a refusal that says `keep` is cleared and the
/// session now finishes with `done`; a store or git host failure passes through, noting that `keep` is cleared.
pub fn release_and_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    id: TaskId,
    own_session: Option<&str>,
) -> Result<CloseReport> {
    let Some(via) = ReleaseVia::of_close(env.actor) else {
        return Err(refused());
    };
    let task = store.task(id)?;
    let name = task.name.to_string();
    release(store, env.actor, id, via)?;
    if matches!(
        task.state,
        TaskState::Queued | TaskState::Failed | TaskState::Interrupted | TaskState::Parked
    ) {
        return close_with_git(store, env, git, id, own_session);
    }
    if let Err(error) = begin_checked_close(store, env, git, id, CloseGoBy::User, false) {
        if error
            .chain()
            .any(|cause| cause.is::<StoreError>() || cause.is::<GitHostError>())
        {
            return Err(error.context(format!(
                "{name} is released (keep is cleared), but its close failed"
            )));
        }
        return Err(Refusal::wrong_state(format!(
            "{name} is released: keep is cleared, so its session gets `Closing yourself` back and finishes with `done`; \
             the checked close refused for now: {error:#}. `headwork close {name}` once more closes it without the checks"
        ))
        .into());
    }
    end_closing(store, env, id, own_session, OwnExit::Detached)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_users_closes_release() {
        assert_eq!(
            ReleaseVia::of_close(Actor::User),
            Some(ReleaseVia::Cli),
            "terminal"
        );
        assert_eq!(
            ReleaseVia::of_close(Actor::Console),
            Some(ReleaseVia::Console),
            "console"
        );
        assert_eq!(
            ReleaseVia::of_close(Actor::Desk),
            Some(ReleaseVia::Desk),
            "desk"
        );
        for actor in [Actor::Worker, Actor::Hook, Actor::Tick] {
            assert_eq!(ReleaseVia::of_close(actor), None, "{actor}");
            assert!(!may_release(actor), "{actor}");
        }
    }
}
