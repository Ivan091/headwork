//! One kept worktree of a closed task: looked at, saved when it holds work, and removed. The tick's stage
//! `kept_worktrees` and `headwork clean` both call [`settle`]; the decisions are `headwork_core::kept`'s.

use std::path::Path;

use anyhow::Result;
use headwork_adapters::worktree::kept::{Found, is_inside};
use headwork_adapters::worktree::{WorktreeError, Worktrees, same_path};
use headwork_core::kept::{
    FILES_NAMED, Holding, KeptPlan, name_files, plan, tag_slug, untouchable,
};
use headwork_core::{SessionState, TaskState};
use headwork_store::{KeptWorktree, Store};
use serde::Serialize;

use super::Env;
use super::close::leave_folder;
use super::tick::was_told_to_keep;

/// The event of a kept worktree that went, with its `path`, `outcome`, `tag` and saved `files`.
pub const EVENT_KEPT_REMOVED: &str = "kept-worktree-removed";

/// The event of a try that left a kept worktree, with its `path` and `reason`.
pub const EVENT_KEPT_LEFT: &str = "kept-worktree-left";

/// Whether [`settle`] changes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every check, no change.
    DryRun,
    /// Save and remove.
    Remove,
}

/// What became of a kept worktree, or would.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum KeptEnd {
    /// Its folder was gone.
    Gone,
    /// Removed: nothing in it was without a commit.
    Removed {
        /// The tag on its commit; none in a dry run.
        tag: Option<String>,
    },
    /// Its files were saved and it was removed.
    Saved {
        /// The tag on the saved commit; none in a dry run.
        tag: Option<String>,
        /// The first files saved.
        files: Vec<String>,
        /// How many files were saved.
        count: usize,
    },
    /// It was not looked at, since something may still use it.
    Skipped {
        /// Why.
        reason: String,
    },
    /// It holds work headwork does not remove, or what it holds cannot be told.
    Left {
        /// Why.
        reason: String,
    },
    /// It could go, and saving or removing it failed.
    Failed {
        /// Why.
        error: String,
    },
}

/// Looks at one kept worktree and, in [`Mode::Remove`], saves what it holds, removes it and records what happened.
///
/// # Errors
///
/// Fails when the store fails. A failure of git or of the file system leaves the folder and is part of the answer.
pub fn settle(
    store: &mut Store,
    env: &Env<'_>,
    worktrees: &Worktrees,
    kept: &KeptWorktree,
    mode: Mode,
) -> Result<KeptEnd> {
    if let Some(reason) = in_use(store, worktrees, kept)? {
        return Ok(KeptEnd::Skipped { reason });
    }
    let folder = Path::new(&kept.path);
    let slug = backup_slug(store, kept)?;
    let found = worktrees.look_at_kept(folder, &slug, &kept.branch);
    let end = match (plan(&found.holding), mode) {
        (KeptPlan::Leave { reason }, _) => KeptEnd::Left { reason },
        (KeptPlan::Record, _) => KeptEnd::Gone,
        (KeptPlan::Remove, Mode::DryRun) => KeptEnd::Removed { tag: None },
        (KeptPlan::SaveAndRemove, Mode::DryRun) => match worktrees.check_save(folder) {
            Ok(()) => saved(&found, None),
            Err(error) => KeptEnd::Failed {
                error: error.to_string(),
            },
        },
        (go @ (KeptPlan::Remove | KeptPlan::SaveAndRemove), Mode::Remove) => {
            if let Some(reason) = in_use(store, worktrees, kept)? {
                return Ok(KeptEnd::Skipped { reason });
            }
            leave_folder(env, folder);
            let gone = if go == KeptPlan::Remove {
                remove(worktrees, folder, &kept.path, &slug, &found)
                    .map(|tag| KeptEnd::Removed { tag: Some(tag) })
            } else {
                save_and_remove(worktrees, folder, &slug).map(|tag| saved(&found, Some(tag)))
            };
            match gone {
                Ok(_) if folder.exists() => KeptEnd::Failed {
                    error: "git removed the worktree and left the folder".to_owned(),
                },
                Ok(end) => end,
                Err(error) => KeptEnd::Failed {
                    error: error.to_string(),
                },
            }
        }
    };
    if mode == Mode::Remove {
        record(store, env, kept, &end)?;
    }
    Ok(end)
}

fn saved(found: &Found, tag: Option<String>) -> KeptEnd {
    let files = match &found.holding {
        Holding::Work { files, .. } => files.as_slice(),
        Holding::Gone | Holding::Clean | Holding::Forgotten { .. } | Holding::Unsure { .. } => &[],
    };
    KeptEnd::Saved {
        tag,
        count: files.len(),
        files: files.iter().take(FILES_NAMED).cloned().collect(),
    }
}

fn remove(
    worktrees: &Worktrees,
    folder: &Path,
    path: &str,
    slug: &str,
    found: &Found,
) -> Result<String, WorktreeError> {
    let commit = found
        .commit
        .as_deref()
        .ok_or_else(|| WorktreeError::Unsure("its commit is not known".to_owned()))?;
    let tag = worktrees.confirmed_tag(&format!("backup/{slug}"), commit)?;
    if found.registered {
        worktrees.remove_path(path)?;
    } else {
        worktrees.delete_forgotten(folder)?;
    }
    Ok(tag)
}

fn save_and_remove(
    worktrees: &Worktrees,
    folder: &Path,
    slug: &str,
) -> Result<String, WorktreeError> {
    let saved = worktrees.save_kept(folder, slug)?;
    worktrees.remove_saved(folder, &saved).map_err(|error| {
        WorktreeError::Unsure(format!("its files are saved as {}, but {error}", saved.tag))
    })?;
    Ok(saved.tag)
}

fn record(store: &mut Store, env: &Env<'_>, kept: &KeptWorktree, end: &KeptEnd) -> Result<()> {
    let event = |store: &Store, kind, mut data: serde_json::Value| {
        data["path"] = kept.path.clone().into();
        store.append_event(env.actor, Some(kept.task), None, kind, &data)
    };
    match end {
        KeptEnd::Skipped { .. } => {}
        KeptEnd::Gone | KeptEnd::Removed { .. } | KeptEnd::Saved { .. } => {
            store.record_kept_removed(kept, env.actor)?;
            event(store, EVENT_KEPT_REMOVED, serde_json::to_value(end)?)?;
        }
        KeptEnd::Left { reason } | KeptEnd::Failed { error: reason } => {
            store.record_kept_try(&kept.path, reason)?;
            event(
                store,
                EVENT_KEPT_LEFT,
                serde_json::json!({ "reason": reason }),
            )?;
        }
    }
    Ok(())
}

/// Why the folder is not to be touched: its task is not closed or has a running session, the user said to keep it
/// and it still exists, or a task that is not closed records the same folder or one inside it.
fn in_use(store: &Store, worktrees: &Worktrees, kept: &KeptWorktree) -> Result<Option<String>> {
    let task = store.task(kept.task)?;
    let session_live = store.session_of(task.id)?.is_some_and(|session| {
        matches!(session.state, SessionState::Live | SessionState::Starting)
    });
    let folder = Path::new(&kept.path);
    let mut other = None;
    for (id, row, _) in store.recorded_worktrees()? {
        if id == kept.task || row.state == "removed" {
            continue;
        }
        let owner = store.task(id)?;
        let path = Path::new(&row.path);
        if owner.state != TaskState::Closed && (same_path(path, folder) || is_inside(path, folder))
        {
            other = Some(owner.name.to_string());
            break;
        }
    }
    let told_to_keep =
        !kept.helper && was_told_to_keep(store, kept.task)? && !worktrees.is_kept_gone(folder);
    Ok(untouchable(
        task.state,
        session_live,
        told_to_keep,
        other.as_deref(),
    ))
}

fn backup_slug(store: &Store, kept: &KeptWorktree) -> Result<String> {
    let folder = Path::new(&kept.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(if kept.helper {
        tag_slug(&kept.branch, &folder)
    } else {
        tag_slug(store.task(kept.task)?.slug().as_str(), &folder)
    })
}

/// The files a save took, in one line.
#[must_use]
pub fn files_line(files: &[String], count: usize) -> String {
    let more = count.saturating_sub(files.len());
    if more == 0 {
        name_files(files)
    } else {
        format!("{} and {more} more", name_files(files))
    }
}
