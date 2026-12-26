//! `open`: the one way a task's session opens, whoever asks for it.
//!
//! The queue start, the tick's further tries of a start, `resume`, the tick's automatic resume, the relaunch for a pull request
//! comment and `backlog retry` on an interrupted task all call `open::open`; each keeps its own conditions (dispatch pause,
//! parking, room, a lead before its parts) and moves the task to `spawning` first.
//!
//! An error here decides nothing: the host may have made the pane all the same, and a working `claude` may appear in it
//! later. The error is logged and the task stays `spawning`. The one test is whether its session starts in time, counted from
//! the last sign of life of its start; the tick's `starts` stage makes it, and tries the start again when it did not.

use std::path::Path;

use anyhow::{Result, ensure};
use headwork_core::config::TaskVars;
use headwork_core::lifecycle::Trigger;
use headwork_core::{PermissionMode, RecapKind, Role, TaskState};
use headwork_store::{NewSession, SessionRow, Store, StoreError, Task};

use super::launch::{self, StartMode};
use super::place::{self, Opening};
use super::{Env, resume, slashed};

/// How the opening of a task's session went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The host shows its pane.
    Pane {
        /// The host surface.
        surface: String,
    },
    /// The start answered with an error, so whether the session runs is not known yet.
    Unconfirmed {
        /// Why.
        error: String,
    },
    /// The task's folder is gone or could not be made, so nothing was started; the task is `failed`.
    Failed {
        /// Why.
        error: String,
    },
}

/// Opens a new session for `task`, which is `spawning`: makes its worktree when it has none, records the session, ends what
/// earlier sessions of the task left running, writes the recap file when one is due, and starts `headwork launch` in a pane.
///
/// The session is recorded only once the worktree stands, so its time to start does not run while a slow worktree command does.
/// A worktree that cannot be made fails the task at once: a second run would find, and trust, a half-made folder.
///
/// The session starts from the brief, and from the newest recap whenever the task has one. It comes back in the permission
/// mode the session before it was in, read from its transcript under `claude_dir`.
///
/// # Errors
///
/// Fails when the store fails before the session is recorded; a later error comes back as [`Opened::Unconfirmed`].
pub(super) fn open(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    claude_dir: &Path,
) -> Result<Opened> {
    if let Err(error) = ensure_worktree(store, env, task) {
        store.append_event(
            env.actor,
            Some(task.id),
            None,
            "launch-error",
            &launch::launch_error_data(&error),
        )?;
        let error = format!("{error:#}");
        return match store.transition(task.id, &Trigger::LaunchFailed, env.actor) {
            Ok(_) | Err(StoreError::Refused { .. }) => Ok(Opened::Failed { error }),
            Err(failed) => Err(failed.into()),
        };
    }
    let now = store.task(task.id)?.state;
    if now != TaskState::Spawning {
        return Ok(Opened::Failed {
            error: format!("the task became {now} while its worktree was made"),
        });
    }
    let mode = start_mode(store, task)?;
    let permission = last_permission_mode(claude_dir, store.session_of(task.id)?.as_ref());
    let session = uuid::Uuid::new_v4().to_string();
    store.record_session(
        &NewSession {
            id: session.clone(),
            task_id: Some(task.id),
            role: Role::Worker,
            rc_name: super::title::shown_of(store, task)?,
            host: "zellij".to_owned(),
            host_workspace: None,
            host_surface: None,
        },
        env.actor,
    )?;
    if let Some(permission) = permission {
        store.set_session_mode(&session, permission, env.actor)?;
    }
    match open_pane(store, env, task, &session, mode) {
        Ok(surface) => Ok(Opened::Pane { surface }),
        Err(error) => {
            store.append_event(
                env.actor,
                Some(task.id),
                Some(&session),
                "launch-error",
                &launch::launch_error_data(&error),
            )?;
            Ok(Opened::Unconfirmed {
                error: format!("{error:#}"),
            })
        }
    }
}

/// A first start knows only its brief; a task that was lost or parked, or that has a recap, starts from both.
fn start_mode(store: &Store, task: &Task) -> Result<StartMode> {
    if task.state_before_park.is_none() && store.latest_recap(task.id)?.is_none() {
        return Ok(StartMode::New);
    }
    let lost = store.transition_event_id(task.id, TaskState::Interrupted)?;
    let parked = store.transition_event_id(task.id, TaskState::Parked)?;
    Ok(StartMode::Fresh {
        crash: lost > parked,
    })
}

fn last_permission_mode(claude_dir: &Path, session: Option<&SessionRow>) -> Option<PermissionMode> {
    let session = session?;
    resume::transcript_mode(claude_dir, &session.id).or(session.permission_mode)
}

fn open_pane(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    session: &str,
    mode: StartMode,
) -> Result<String> {
    let main = env.main_path(task)?;
    let dir = env.task_dir(task)?;
    end_earlier_sessions(store, env, task)?;
    let mut argv = vec![
        env.exe.display().to_string(),
        "launch".to_owned(),
        "--task".to_owned(),
        task.id.to_string(),
        "--session".to_owned(),
        session.to_owned(),
    ];
    if let StartMode::Fresh { crash } = mode {
        ensure_handoff(store, env, task, crash)?;
        store.forget_running_review_nodes(task.id)?;
        argv.push("--fresh".to_owned());
        if crash {
            argv.push("--crash".to_owned());
        }
    }
    argv.extend(["--home".to_owned(), env.home.root().display().to_string()]);
    super::trust::before_start(store, env, task)?;
    let (workspace, fresh) = place::workspace_for(store, env, task, &main)?;
    store.set_session_workspace(session, workspace.as_str(), env.actor)?;
    place::open(
        store,
        env,
        &Opening {
            task,
            session,
            workspace: &workspace,
            fresh,
            dir: &dir,
            argv: &argv,
        },
    )
}

/// Makes and records the task's worktree when it has none yet; one it had and lost is never made again, since the work in
/// it is gone.
fn ensure_worktree(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<()> {
    if task.in_main {
        return Ok(());
    }
    let (main, dir) = (env.main_path(task)?, env.task_dir(task)?);
    if store.worktree_of(task.id)?.is_some() {
        ensure!(dir.is_dir(), "the folder {} is gone", dir.display());
        return Ok(());
    }
    let slug = task.slug().as_str();
    if !dir.exists() {
        let (main_text, dir_text) = (slashed(&main), slashed(&dir));
        let vars = TaskVars {
            slug,
            branch: slug,
            main: &main_text,
            worktree: &dir_text,
        };
        env.worktrees(task)?
            .create(&env.project(task)?.worktree_new, &vars)?;
        ensure!(
            dir.is_dir(),
            "the worktree command did not create {}",
            dir.display()
        );
    }
    store.record_worktree(task.id, &slashed(&dir), slug, env.actor)?;
    Ok(())
}

/// Ends the processes of every earlier session of the task that still run as themselves, so the new session is the
/// task's only worker and the handoff reads the branch after the last of them stopped committing; logs
/// `earlier-session-ended` for each.
fn end_earlier_sessions(store: &Store, env: &Env<'_>, task: &Task) -> Result<()> {
    for earlier in store.sessions_of_task(task.id)? {
        if !super::session_procs::any_runs(env.home, &earlier) {
            continue;
        }
        let ended = super::session_procs::end_all(env.home, &earlier)?;
        ended.log(store, env.actor, Some(task.id), &earlier.id)?;
        store.append_event(
            env.actor,
            Some(task.id),
            Some(&earlier.id),
            "earlier-session-ended",
            &serde_json::json!({ "ended": ended.any }),
        )?;
    }
    Ok(())
}

/// Makes sure the file the new session reads holds what the old one knew. A park wrote it; after a crash (or when it is
/// missing) it is built now from the task's newest recap and the facts the store and the worktree still hold.
fn ensure_handoff(store: &Store, env: &Env<'_>, task: &Task, crash: bool) -> Result<()> {
    if !crash && env.home.handoff_path(&task.name).is_file() {
        return Ok(());
    }
    let own = store
        .latest_recap_of_kind(task.id, RecapKind::Session)?
        .map(|recap| {
            format!(
                "(written by the session before the restart, at {})\n\n{}",
                recap.created_at, recap.body
            )
        });
    let facts = super::recap::mechanical(
        store,
        env,
        task,
        if crash {
            "resumed after a crash"
        } else {
            "resumed with no recap on file"
        },
    )?;
    super::recap::write_handoff(env, task, own.as_deref(), &facts)?;
    Ok(())
}
