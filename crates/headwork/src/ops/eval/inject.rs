//! The faults the runner causes itself: a real claude would just do the work, and a case would pass without testing its
//! mechanism. A fault that never happened is a mark.

use std::path::Path;

use anyhow::{Context, Result};
use headwork_adapters::forge::Forge;
use headwork_adapters::proc;
use headwork_store::{Store, TaskId};
use serde_json::Value;

use super::PROJECTS_DIR;
use super::case::Faults;
use super::run::{PROJECT, git};
use crate::home::Home;

/// The faults of one run and whether the one that waits for its moment happened.
#[derive(Debug)]
pub(super) struct Injection {
    faults: Faults,
    killed: bool,
}

impl Injection {
    pub(super) const fn new(faults: Faults) -> Self {
        Self {
            faults,
            killed: false,
        }
    }

    /// Sets what has to stand before the items start.
    pub(super) fn arm(faults: Faults, home: &Path) -> Result<()> {
        if faults.fail_first_ci {
            Forge::of_home(home).repo(PROJECT)?.fail_next_ci()?;
        }
        Ok(())
    }

    /// Ends the `claude` of a task of `board`, once, when a branch of the project holds a commit of its own.
    pub(super) fn look(&mut self, home: &Path, board: &Value) -> Result<()> {
        if !self.faults.kill_after_commit || self.killed {
            return Ok(());
        }
        let main = home.join(PROJECTS_DIR).join(PROJECT);
        let commit = git(
            &main,
            &["rev-list", "-n1", "--branches", "--not", "origin/master"],
        )?;
        if commit.trim().is_empty() {
            return Ok(());
        }
        let path = Home::at(Some(home.to_owned()))?.store_path();
        let store = Store::open_read_only(&path).context("reading the sessions to end one")?;
        let tasks = board["tasks"].as_array().into_iter().flatten();
        for id in tasks.filter_map(|task| task["id"].as_i64()) {
            let record = store
                .session_of(TaskId(id))?
                .and_then(|session| session.claude());
            if let Some(record) = record
                && proc::end_recorded_tree(&record)
                    .context("ending the session's claude")?
                    .is_alive()
            {
                self.killed = true;
                break;
            }
        }
        Ok(())
    }

    /// The marks of the faults that never happened.
    pub(super) fn missed(&self, home: &Path) -> Result<Vec<String>> {
        let mut marks = Vec::new();
        if self.faults.kill_after_commit && !self.killed {
            marks.push("the session was never crashed".to_owned());
        }
        if self.faults.fail_first_ci && Forge::of_home(home).repo(PROJECT)?.ci_failure_pending() {
            marks.push("the first CI run was never failed".to_owned());
        }
        Ok(marks)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn a_fault_that_never_happened_is_marked() {
        let dir = tempdir();
        let home = dir.path();
        let shim = home.join("gh");
        std::fs::write(&shim, "").unwrap();
        let repo = Forge::of_home(home).create(PROJECT, &[], &shim).unwrap();
        let faults = Faults {
            kill_after_commit: true,
            fail_first_ci: true,
        };
        Injection::arm(faults, home).unwrap();
        assert!(repo.ci_failure_pending(), "armed");
        assert_eq!(
            Injection::new(faults).missed(home).unwrap(),
            [
                "the session was never crashed",
                "the first CI run was never failed"
            ]
        );
        assert!(
            Injection::new(Faults::default())
                .missed(home)
                .unwrap()
                .is_empty(),
            "none asked"
        );
    }
}
