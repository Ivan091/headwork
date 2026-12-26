//! `reap`: end what ended sessions left running, and orphaned idle `tail` and `bash`; the decisions are
//! [`headwork_core::reap`], this gathers the facts and ends the processes.
//!
//! Each process is ended alone (never its tree, so a protected child is never taken along) and only while it is still
//! the process the snapshot saw: a pid another program took since is left alone. Every end is logged as `reaped`.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use headwork_adapters::proc::{self, ProcessIdentity};
use headwork_core::reap::{
    EndedSession, Facts, Proc, Reason, Root, SETTLE_S, Spare, Verdict, plan, plan_settled_after,
};
use headwork_core::test_guard::{Process, descends_from};
use headwork_store::{Store, TaskId};
use serde::Serialize;

use super::Env;

/// How `reap` runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReapOptions {
    /// Report what would be ended and end nothing.
    pub dry_run: bool,
    /// In a dry run, judge the sessions that ended within the settle window too; ignored otherwise.
    pub just_ended: bool,
}

/// What became of a process `reap` chose to end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum Outcome {
    /// A dry run: it would be ended.
    WouldEnd,
    /// Ended.
    Ended,
    /// It was gone, or another program held its pid, by the time of the kill.
    Gone,
    /// The kill failed.
    Failed {
        /// Why.
        error: String,
    },
}

/// One process `reap` chose to end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reaped {
    /// Its id.
    pub pid: u32,
    /// Its program.
    pub image: String,
    /// Why it was chosen.
    pub why: Reason,
    /// What became of it.
    pub outcome: Outcome,
}

/// What `reap` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReapReport {
    /// It was a dry run.
    pub dry_run: bool,
    /// The processes chosen, those started last first.
    pub ended: Vec<Reaped>,
    /// The leftovers left running, and why.
    pub spared: Vec<Verdict<Spare>>,
    /// Git Bash's process list was read; without it no shell was judged orphaned.
    pub shells_judged: bool,
}

impl ReapReport {
    /// Some kill failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.ended
            .iter()
            .any(|reaped| matches!(reaped.outcome, Outcome::Failed { .. }))
    }
}

/// Ends what ended sessions left running and orphaned idle shells, or with `dry_run` only says what it would end.
///
/// # Errors
///
/// Fails when the store fails.
pub fn reap(store: &mut Store, env: &Env<'_>, options: ReapOptions) -> Result<ReapReport> {
    let (procs, shells_known) = proc::snapshot();
    let now = now();
    let sessions = ended_sessions(store, |_| true)?;
    let jobs = live_jobs(store)?;
    let settle = if options.dry_run && options.just_ended {
        0
    } else {
        SETTLE_S
    };
    let facts = Facts {
        now,
        procs: &procs,
        sessions: &sessions,
        jobs: &jobs,
        shells_known,
        parents_kept: cfg!(windows),
    };
    let decided = plan_settled_after(&facts, settle);
    let (ended, out_of_reach) = end(store, env, None, &procs, decided.end, options.dry_run)?;
    let mut spared = decided.spare;
    spared.extend(out_of_reach);
    Ok(ReapReport {
        dry_run: options.dry_run,
        ended,
        spared,
        shells_judged: shells_known,
    })
}

/// Ends what the sessions of a closing task left running once its tree is gone, without waiting for them to settle.
///
/// On unix a `nohup cmd &` from a `Bash` call runs in a session of its own, outlives the tree and is found by its
/// working folder (see [`headwork_core::reap`]).
///
/// # Errors
///
/// Fails when the store fails.
pub fn end_task_leftovers(store: &mut Store, env: &Env<'_>, task: TaskId) -> Result<Vec<Reaped>> {
    let sessions: Vec<EndedSession> = ended_sessions(store, |row| row.task == Some(task.0))?
        .into_iter()
        .map(|session| EndedSession {
            ended: None,
            ..session
        })
        .collect();
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let jobs = live_jobs(store)?;
    let (procs, shells_known) = proc::snapshot();
    let decided = plan(&Facts {
        now: now(),
        procs: &procs,
        sessions: &sessions,
        jobs: &jobs,
        shells_known,
        parents_kept: cfg!(windows),
    });
    let leftovers = decided
        .end
        .into_iter()
        .filter(|verdict| matches!(verdict.why, Reason::Session { .. }))
        .collect();
    end(store, env, Some(task), &procs, leftovers, false).map(|(ended, _)| ended)
}

/// The processes left alone because the home may not end them ([`Spare::OutOfReach`]).
type OutOfReach = Vec<Verdict<Spare>>;

/// The verdicts this home may carry out, and what it has to leave: all of them and nothing, or over an eval home only those
/// on a process its store recorded or one such a process started. A leftover known only by its folder, and an orphan of
/// the machine, are left alone there.
fn within_reach(
    store: &Store,
    env: &Env<'_>,
    procs: &[Proc],
    chosen: Vec<Verdict<Reason>>,
) -> Result<(Vec<Verdict<Reason>>, OutOfReach)> {
    if !env.home.is_eval() {
        return Ok((chosen, Vec::new()));
    }
    let recorded = store.recorded_processes()?;
    let table: Vec<Process> = procs
        .iter()
        .map(|process| Process {
            pid: process.pid,
            parent: process.parent,
            image: process.image.clone(),
            started: process.started,
            argv: Vec::new(),
        })
        .collect();
    let (within, beyond): (Vec<_>, Vec<_>) = chosen
        .into_iter()
        .partition(|verdict| descends_from(&table, verdict.pid, &recorded));
    let beyond = beyond
        .into_iter()
        .map(|verdict| Verdict {
            pid: verdict.pid,
            image: verdict.image,
            started: verdict.started,
            why: Spare::OutOfReach {
                session: match verdict.why {
                    Reason::Session { name } => Some(name),
                    Reason::Orphan => None,
                },
            },
        })
        .collect();
    Ok((within, beyond))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn ended_sessions(
    store: &Store,
    keep: impl Fn(&headwork_store::EndedSession) -> bool,
) -> Result<Vec<EndedSession>> {
    Ok(store
        .ended_sessions()?
        .into_iter()
        .filter(|row| keep(row))
        .filter_map(|row| {
            Some(EndedSession {
                name: row.name,
                roots: [
                    (row.launcher_pid, row.launcher_started),
                    (row.claude_pid, row.claude_started),
                ]
                .into_iter()
                .filter_map(|(pid, started)| pid.map(|pid| Root { pid, started }))
                .collect(),
                started: row.started?,
                ended: row.ended,
                last_seen: row.last_seen,
                folders: with_resolved(row.folders),
            })
        })
        .collect())
}

/// The folders as recorded and as the system resolves them (`/tmp` is `/private/tmp` on macOS), since a process
/// reports its working folder resolved.
fn with_resolved(folders: Vec<String>) -> Vec<String> {
    let resolved: Vec<String> = folders
        .iter()
        .filter_map(|folder| std::fs::canonicalize(folder).ok())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let mut all = folders;
    for folder in resolved {
        if !all.contains(&folder) {
            all.push(folder);
        }
    }
    all
}

fn live_jobs(store: &Store) -> Result<Vec<u32>> {
    Ok(store
        .jobs_with_pid()?
        .iter()
        .filter(|job| super::jobs::liveness(job).is_some_and(|now| now.is_alive()))
        .filter_map(|job| job.pid)
        .collect())
}

/// The event of a leftover an eval home left running because it may not end it.
pub const EVENT_OUT_OF_REACH: &str = "reap-out-of-reach";

/// Ends the `chosen` processes this home may end and returns them with the ones left alone, each of which is logged.
fn end(
    store: &Store,
    env: &Env<'_>,
    task: Option<TaskId>,
    procs: &[Proc],
    chosen: Vec<Verdict<Reason>>,
    dry_run: bool,
) -> Result<(Vec<Reaped>, OutOfReach)> {
    let (chosen, out_of_reach) = within_reach(store, env, procs, chosen)?;
    if !dry_run {
        for spared in &out_of_reach {
            store.append_event(
                env.actor,
                task,
                None,
                EVENT_OUT_OF_REACH,
                &serde_json::json!({ "pid": spared.pid, "image": spared.image }),
            )?;
        }
    }
    let mut ended = Vec::with_capacity(chosen.len());
    for verdict in chosen {
        let outcome = if dry_run {
            Outcome::WouldEnd
        } else {
            let identity = ProcessIdentity {
                image: verdict.image.clone(),
                started: verdict.started,
            };
            match proc::kill_one(verdict.pid, &identity) {
                Ok(true) => Outcome::Ended,
                Ok(false) => Outcome::Gone,
                Err(error) => Outcome::Failed {
                    error: error.to_string(),
                },
            }
        };
        if matches!(outcome, Outcome::Ended | Outcome::Failed { .. }) {
            store.append_event(
                env.actor,
                task,
                None,
                "reaped",
                &serde_json::json!({
                    "pid": verdict.pid,
                    "image": verdict.image,
                    "why": verdict.why,
                    "outcome": outcome,
                }),
            )?;
        }
        ended.push(Reaped {
            pid: verdict.pid,
            image: verdict.image,
            why: verdict.why,
            outcome,
        });
    }
    Ok((ended, out_of_reach))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly")]
mod tests {
    use headwork_adapters::host::fake::FakeHost;
    use headwork_core::{Actor, Config};

    use super::*;
    use crate::home::Home;

    fn own_process(started: u64) -> Proc {
        Proc {
            pid: std::process::id(),
            parent: None,
            image: "a-test".to_owned(),
            started,
            cpu_ms: 0,
            cwd: None,
        }
    }

    #[test]
    fn a_process_an_eval_home_did_not_record_is_left_running_and_said_so() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().join("target/headwork-eval/demo"))).unwrap();
        let store = home.open_store().unwrap();
        let config = Config::default();
        let host = FakeHost::new();
        let env = Env {
            home: &home,
            config: &config,
            host: &host,
            exe: std::path::Path::new("headwork"),
            actor: Actor::User,
        };
        let process = own_process(1_000);
        let chosen = |why| {
            vec![Verdict {
                pid: process.pid,
                image: process.image.clone(),
                started: process.started,
                why,
            }]
        };
        let named = Reason::Session {
            name: "thing".to_owned(),
        };
        for (why, session) in [(Reason::Orphan, None), (named, Some("thing".to_owned()))] {
            let (ended, spared) = end(
                &store,
                &env,
                None,
                std::slice::from_ref(&process),
                chosen(why),
                false,
            )
            .unwrap();
            assert!(ended.is_empty(), "nothing is even tried: {ended:?}");
            assert_eq!(
                spared.first().map(|left| (left.pid, &left.why)),
                Some((process.pid, &Spare::OutOfReach { session })),
                "it is reported"
            );
        }
        let logged = store
            .events(headwork_store::EventFilter {
                task: None,
                limit: 10,
            })
            .unwrap();
        assert_eq!(
            logged
                .iter()
                .filter(|event| event.kind == EVENT_OUT_OF_REACH)
                .count(),
            2,
            "and logged"
        );

        let plain = Home::at(Some(dir.path().join("home"))).unwrap();
        let env = Env {
            home: &plain,
            ..env
        };
        let (kept, spared) = within_reach(
            &store,
            &env,
            std::slice::from_ref(&process),
            chosen(Reason::Orphan),
        )
        .unwrap();
        assert_eq!((kept.len(), spared.len()), (1, 0), "an ordinary home may");
    }
}
