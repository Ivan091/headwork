//! The stage `kept_worktrees`: removes the folders of worktrees recorded `kept`, each tried at most once a day, and
//! keeps one `worktree-refused` finding per folder that still exists.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use headwork_core::kept::is_due;
use headwork_core::{FindingId, TaskState};
use headwork_store::KeptWorktree;

use super::{Run, Status};
use crate::ops::kept::{KeptEnd, Mode, settle};

/// How long one pass goes on starting tries; a folder left over is tried in the next pass.
const TRIES_FOR: Duration = Duration::from_secs(60);

impl Run<'_, '_> {
    /// Tries each due kept worktree, raises the finding of every folder left and clears the others.
    ///
    /// It runs before `closing`, so a finding that stage raises is never cleared in the same pass.
    pub(super) fn kept_worktrees(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let started = Instant::now();
        let mut own = HashSet::new();
        for kept in self.store.kept_worktrees()? {
            let name = self.name(kept.task)?;
            let is_newest = !kept.helper && own.insert(kept.task);
            let key = if is_newest {
                format!("worktree-kept:{name}")
            } else {
                format!("worktree-kept:{name}:{}", kept.path)
            };
            let may_try = started.elapsed() < TRIES_FOR;
            let result = self.kept_worktree(&kept, &key, &name, may_try);
            if result.is_err() {
                self.seen
                    .entry(FindingId::WorktreeRefused)
                    .or_default()
                    .push(key);
            }
            self.settle_task(
                "kept-worktrees",
                &[FindingId::WorktreeRefused],
                kept.task,
                result,
            )?;
        }
        self.sweep(FindingId::WorktreeRefused)
    }

    fn kept_worktree(
        &mut self,
        kept: &KeptWorktree,
        key: &str,
        name: &str,
        may_try: bool,
    ) -> Result<()> {
        let task = self.store.task(kept.task)?;
        if task.state != TaskState::Closed {
            if self.store.finding_detail(key)?.is_some() {
                self.seen
                    .entry(FindingId::WorktreeRefused)
                    .or_default()
                    .push(key.to_owned());
            }
            return Ok(());
        }
        let folder = Path::new(&kept.path);
        let mut why = kept.last_error.clone();
        let mut skipped = None;
        match self.env().worktrees(&task) {
            Ok(worktrees) => {
                let is_tried =
                    (may_try && is_due(kept.since_try_s)) || worktrees.is_kept_gone(folder);
                if is_tried {
                    match settle(self.store, self.env(), &worktrees, kept, Mode::Remove)? {
                        KeptEnd::Gone | KeptEnd::Removed { .. } | KeptEnd::Saved { .. } => {
                            return Ok(());
                        }
                        KeptEnd::Skipped { reason } => skipped = Some(reason),
                        KeptEnd::Left { reason } | KeptEnd::Failed { error: reason } => {
                            why = Some(reason);
                        }
                    }
                }
            }
            Err(error) => skipped = Some(format!("{error:#}")),
        }
        let detail = serde_json::json!({
            "decided": "kept",
            "why": skipped.as_deref().or(why.as_deref()).unwrap_or("not tried yet"),
            "branch": kept.branch,
            "path": kept.path,
        });
        self.standing(
            key,
            FindingId::WorktreeRefused,
            Some(kept.task),
            Status::Standing,
            &detail,
            None,
        )?;
        if skipped.is_some() || why.is_some() {
            self.store.refresh_finding_detail(key, &detail)?;
        }
        let (None, Some(why)) = (skipped, why) else {
            return Ok(());
        };
        if !self.store.finding_told(key)?
            && self.notify_finding(
                FindingId::WorktreeRefused,
                &format!(
                    "headwork could not remove the worktree {} of {name}: {why}",
                    kept.path
                ),
            )
        {
            self.store.note_finding_told(
                key,
                FindingId::WorktreeRefused,
                Some(kept.task),
                self.actor(),
            )?;
        }
        Ok(())
    }
}
