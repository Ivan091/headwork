//! A session's launcher and `claude`, judged by what was recorded with their pids.
//!
//! Windows reuses process ids, so a task that sat in `closing` for days may have its recorded pids held by unrelated
//! programs (zellij, a shell). Every check and kill of a session's processes goes through here: a pid counts as the
//! session's only while [`headwork_core::process::RecordedPid::judge`] says it still names the recorded process, and
//! a pid another program took over counts as gone and is never signalled.

use anyhow::{Context as _, Result, bail};
use headwork_adapters::proc::{self, Liveness, RecordedPid};
use headwork_core::Actor;
use headwork_store::{SessionRow, Store, TaskId};

use crate::home::Home;

/// The machine's processes as the store sees them: whether a recorded one still runs, and ending its tree.
pub trait ProcessTable: std::fmt::Debug + Sync {
    /// How the recorded process stands now.
    fn liveness(&self, record: &RecordedPid) -> Liveness;

    /// Ends the tree of the recorded process when it still runs as itself, and says how it stood before.
    ///
    /// # Errors
    ///
    /// Fails when the process cannot be ended.
    fn end_tree(&self, record: &RecordedPid) -> Result<Liveness>;
}

/// The machine's real process table.
#[derive(Debug, Clone, Copy)]
pub struct SystemProcesses;

impl ProcessTable for SystemProcesses {
    fn liveness(&self, record: &RecordedPid) -> Liveness {
        proc::recorded_liveness(record)
    }

    fn end_tree(&self, record: &RecordedPid) -> Result<Liveness> {
        Ok(proc::end_recorded_tree(record)?)
    }
}

/// A table in which every recorded process is gone and nothing is ever signalled, for a sandbox home whose seeded pids
/// may name real processes on the machine.
#[derive(Debug, Clone, Copy)]
pub struct NoProcesses;

impl ProcessTable for NoProcesses {
    fn liveness(&self, _record: &RecordedPid) -> Liveness {
        Liveness::Gone
    }

    fn end_tree(&self, _record: &RecordedPid) -> Result<Liveness> {
        Ok(Liveness::Gone)
    }
}

/// The machine's real process table, where only a process the eval home's own store recorded, with its start time, may be
/// ended.
#[derive(Debug, Clone)]
pub struct RecordedProcesses {
    home: Home,
}

impl ProcessTable for RecordedProcesses {
    fn liveness(&self, record: &RecordedPid) -> Liveness {
        proc::recorded_liveness(record)
    }

    fn end_tree(&self, record: &RecordedPid) -> Result<Liveness> {
        let before = proc::recorded_liveness(record);
        if !before.is_alive() {
            return Ok(before);
        }
        let path = self.home.store_path();
        let known = Store::open_read_only(&path)
            .and_then(|store| store.recorded_processes())
            .with_context(|| {
                format!(
                    "process {} was not ended: reading what {} recorded",
                    record.pid,
                    path.display()
                )
            })?;
        let recorded = record.identity.as_ref().is_some_and(|identity| {
            known
                .iter()
                .any(|own| own.pid == record.pid && own.started == identity.started)
        });
        if !recorded {
            bail!(
                "refused to end process {}: the store of the eval home {} did not record it",
                record.pid,
                self.home.root().display()
            );
        }
        Ok(proc::end_recorded_tree(record)?)
    }
}

/// The process table of a home, decided by its path alone: the real one, over an eval home [`RecordedProcesses`], over a
/// sandbox home [`NoProcesses`].
#[must_use]
pub fn table(home: &Home) -> Box<dyn ProcessTable> {
    if home.is_sandbox() {
        Box::new(NoProcesses)
    } else if home.is_eval() {
        Box::new(RecordedProcesses { home: home.clone() })
    } else {
        Box::new(SystemProcesses)
    }
}

/// Whether the recorded process still runs as itself.
#[must_use]
pub fn runs(home: &Home, record: &RecordedPid) -> bool {
    table(home).liveness(record).is_alive()
}

/// Whether any of a session's recorded processes still runs as itself.
#[must_use]
pub fn any_runs(home: &Home, session: &SessionRow) -> bool {
    session.processes().iter().any(|record| runs(home, record))
}

/// What ending a session's processes did.
#[derive(Debug, Default)]
pub struct Ended {
    /// At least one process still ran as itself and its tree was ended.
    pub any: bool,
    /// The pids another program held, with that program's image; each was left alone.
    pub reused: Vec<(u32, String)>,
}

impl Ended {
    fn add(&mut self, pid: u32, before: Liveness) {
        match before {
            Liveness::Alive => self.any = true,
            Liveness::Reused { now } => self.reused.push((pid, now.image)),
            Liveness::Gone => {}
        }
    }

    /// Logs a `pid-reused` event for each pid another program held.
    ///
    /// # Errors
    ///
    /// Fails when the store fails.
    pub fn log(
        &self,
        store: &Store,
        actor: Actor,
        task: Option<TaskId>,
        session: &str,
    ) -> Result<()> {
        for (pid, image) in &self.reused {
            store.append_event(
                actor,
                task,
                Some(session),
                "pid-reused",
                &serde_json::json!({ "pid": pid, "image": image }),
            )?;
        }
        Ok(())
    }
}

/// Ends the tree of each of `records` that still runs as itself, in order.
///
/// # Errors
///
/// Fails when a process cannot be ended.
pub fn end(home: &Home, records: &[RecordedPid]) -> Result<Ended> {
    let table = table(home);
    let mut ended = Ended::default();
    for record in records {
        ended.add(record.pid, table.end_tree(record)?);
    }
    Ok(ended)
}

/// Ends the trees of a session's processes that still run as themselves, `claude` first.
///
/// # Errors
///
/// Fails when a process cannot be ended.
pub fn end_all(home: &Home, session: &SessionRow) -> Result<Ended> {
    end(home, &session.processes())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use headwork_adapters::proc::{self, Liveness};

    use super::{end, runs};
    use crate::home::Home;

    fn record_of_own_process() -> proc::RecordedPid {
        let pid = std::process::id();
        proc::RecordedPid {
            pid,
            identity: proc::identify(pid),
            recorded_at: None,
        }
    }

    #[test]
    fn an_eval_home_ends_no_process_its_store_did_not_record() {
        let dir = crate::test_tmp::tempdir();
        let eval = Home::at(Some(dir.path().join("target/headwork-eval/demo"))).unwrap();
        drop(eval.open_store().unwrap());
        let own = record_of_own_process();
        assert!(eval.is_eval(), "the home");
        assert!(runs(&eval, &own), "the real table is read");
        let refused = end(&eval, std::slice::from_ref(&own)).unwrap_err();
        assert!(
            refused.to_string().contains("did not record it"),
            "{refused:#}"
        );
        let nameless = proc::RecordedPid {
            identity: None,
            recorded_at: Some(u64::MAX - 10),
            ..own
        };
        assert!(
            end(&eval, &[nameless]).is_err(),
            "a pid with no recorded start is not known to be the store's"
        );
        assert!(
            proc::recorded_liveness(&own).is_alive(),
            "this process still runs"
        );
    }

    #[test]
    fn a_sandbox_home_sees_every_recorded_process_gone_and_ends_none() {
        let dir = crate::test_tmp::tempdir();
        let sandbox = Home::at(Some(dir.path().join("target/headwork-dev/demo"))).unwrap();
        let plain = Home::at(Some(dir.path().join("home"))).unwrap();
        let own = record_of_own_process();
        assert!(sandbox.is_sandbox() && !plain.is_sandbox(), "the homes");
        assert!(runs(&plain, &own), "the real table sees this process");
        assert!(!runs(&sandbox, &own), "the sandbox table sees it gone");
        let ended = end(&sandbox, std::slice::from_ref(&own)).unwrap();
        assert!(
            !ended.any && ended.reused.is_empty(),
            "nothing was ended over the sandbox"
        );
        assert!(
            proc::recorded_liveness(&own).is_alive(),
            "this process still runs"
        );
        assert_eq!(super::table(&sandbox).liveness(&own), Liveness::Gone);
    }
}
