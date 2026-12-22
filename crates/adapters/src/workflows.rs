//! The workflow runs behind a headwork release: what `headwork release` reads and the one dispatch it sends.
//!
//! `docs/autoupdate.md`, "Releasing: `headwork release`". [`Gh`] asks the `gh` CLI; [`FakeWorkflows`] answers from memory
//! for tests.
//!
//! The workflow files and the branch are the constants of [`headwork_core::release`], never arguments.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use headwork_core::release::{BRANCH, GATE_WORKFLOW, Job, Released, Run, WORKFLOW};
use serde::Deserialize;

use crate::git::{Gh, GitHostError};
use crate::notes::NOTES_DIR;

const RUN_FIELDS: &str = "databaseId,event,status,conclusion,url,headSha";

/// The release and gate workflows of a repository on GitHub.
pub trait Workflows: fmt::Debug {
    /// The newest commit of `master`.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn head(&self, repo: &str) -> Result<String, GitHostError>;

    /// The newest release and its commit; `None` when none is published.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn newest_release(&self, repo: &str) -> Result<Option<Released>, GitHostError>;

    /// The gate runs of `commit`, newest first.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn gate_runs(&self, repo: &str, commit: &str) -> Result<Vec<Run>, GitHostError>;

    /// The newest release runs, newest first.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn release_runs(&self, repo: &str) -> Result<Vec<Run>, GitHostError>;

    /// One run by its id.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn run(&self, repo: &str, id: i64) -> Result<Run, GitHostError>;

    /// The jobs of a run's latest attempt.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn jobs(&self, repo: &str, id: i64) -> Result<Vec<Job>, GitHostError>;

    /// The migration notes `to` has and `from` has not (every one of `to` without a `from`), as paths.
    ///
    /// # Errors
    ///
    /// Fails when GitHub does not answer.
    fn added_notes(
        &self,
        repo: &str,
        from: Option<&str>,
        to: &str,
    ) -> Result<Vec<String>, GitHostError>;

    /// Starts the release workflow on `master`.
    ///
    /// # Errors
    ///
    /// Fails when GitHub refuses or does not answer; the run may have started all the same.
    fn dispatch(&self, repo: &str) -> Result<(), GitHostError>;
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn parsed<T: serde::de::DeserializeOwned>(text: &str, shown: &str) -> Result<T, GitHostError> {
    serde_json::from_str(text).map_err(|source| GitHostError::Parse {
        command: shown.to_owned(),
        source,
    })
}

fn is_missing(error: &GitHostError) -> bool {
    matches!(error, GitHostError::Failed { message, .. } if message.contains("HTTP 404"))
}

fn some_if_found<T>(result: Result<T, GitHostError>) -> Result<Option<T>, GitHostError> {
    match result {
        Ok(found) => Ok(Some(found)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
}

#[derive(Deserialize)]
struct Jobs {
    jobs: Vec<Job>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
}

impl Gh {
    fn api<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, GitHostError> {
        let shown = format!("api {path}");
        let text = self.run_gh(&words(&["api", path]), &shown)?;
        parsed(&text, &shown)
    }

    fn commit_of(&self, repo: &str, reference: &str) -> Result<String, GitHostError> {
        self.api::<Commit>(&format!("repos/{repo}/commits/{reference}"))
            .map(|commit| commit.sha)
    }

    fn note_names(&self, repo: &str, reference: &str) -> Result<Vec<String>, GitHostError> {
        let path = format!("repos/{repo}/contents/{NOTES_DIR}?ref={reference}");
        let entries = some_if_found(self.api::<Vec<Entry>>(&path))?.unwrap_or_default();
        Ok(entries
            .into_iter()
            .map(|entry| entry.name)
            .filter(|name| {
                std::path::Path::new(name)
                    .extension()
                    .is_some_and(|extension| extension == "toml")
            })
            .collect())
    }

    fn list_runs(
        &self,
        repo: &str,
        workflow: &str,
        filter: &[&str],
    ) -> Result<Vec<Run>, GitHostError> {
        let mut args = words(&["run", "list", "--repo", repo, "--workflow", workflow]);
        args.extend(words(filter));
        args.extend(words(&["--limit", "50", "--json", RUN_FIELDS]));
        let shown = format!("run list --workflow {workflow}");
        parsed(&self.run_gh(&args, &shown)?, &shown)
    }
}

impl Workflows for Gh {
    fn head(&self, repo: &str) -> Result<String, GitHostError> {
        self.commit_of(repo, BRANCH)
    }

    fn newest_release(&self, repo: &str) -> Result<Option<Released>, GitHostError> {
        let latest: Option<Latest> =
            some_if_found(self.api(&format!("repos/{repo}/releases/latest")))?;
        latest
            .map(|latest| {
                Ok(Released {
                    commit: self.commit_of(repo, &latest.tag_name)?,
                    tag: latest.tag_name,
                })
            })
            .transpose()
    }

    fn gate_runs(&self, repo: &str, commit: &str) -> Result<Vec<Run>, GitHostError> {
        self.list_runs(repo, GATE_WORKFLOW, &["--commit", commit])
    }

    fn release_runs(&self, repo: &str) -> Result<Vec<Run>, GitHostError> {
        self.list_runs(repo, WORKFLOW, &[])
    }

    fn run(&self, repo: &str, id: i64) -> Result<Run, GitHostError> {
        let id = id.to_string();
        let shown = format!("run view {id}");
        let args = words(&["run", "view", &id, "--repo", repo, "--json", RUN_FIELDS]);
        parsed(&self.run_gh(&args, &shown)?, &shown)
    }

    fn jobs(&self, repo: &str, id: i64) -> Result<Vec<Job>, GitHostError> {
        self.api::<Jobs>(&format!(
            "repos/{repo}/actions/runs/{id}/jobs?filter=latest&per_page=100"
        ))
        .map(|answer| answer.jobs)
    }

    fn added_notes(
        &self,
        repo: &str,
        from: Option<&str>,
        to: &str,
    ) -> Result<Vec<String>, GitHostError> {
        let before = from
            .map(|from| self.note_names(repo, from))
            .transpose()?
            .unwrap_or_default();
        Ok(self
            .note_names(repo, to)?
            .into_iter()
            .filter(|name| !before.contains(name))
            .map(|name| format!("{NOTES_DIR}/{name}"))
            .collect())
    }

    fn dispatch(&self, repo: &str) -> Result<(), GitHostError> {
        let args = words(&["workflow", "run", WORKFLOW, "--ref", BRANCH, "--repo", repo]);
        self.run_gh(&args, &format!("workflow run {WORKFLOW}"))
            .map(drop)
    }
}

/// How a run [`FakeWorkflows::dispatch`] starts comes to its end.
#[derive(Debug, Clone)]
enum Ending {
    Published(String),
    Failed(Vec<Job>),
}

#[derive(Debug, Default)]
struct Told {
    head: String,
    newest: Option<Released>,
    gates: BTreeMap<String, Vec<Run>>,
    releases: Vec<Run>,
    jobs: BTreeMap<i64, Vec<Job>>,
    notes: Vec<String>,
    dispatches: usize,
    ending: Option<Ending>,
    down: bool,
    dispatch: Taking,
    blind: bool,
}

/// What the fake does with a dispatch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Taking {
    /// Takes it and shows its run.
    #[default]
    Shown,
    /// Takes it but its run never shows up.
    Hidden,
    /// Takes it and shows its run, but the answer is lost.
    AnswerLost,
    /// Refuses it.
    Refused,
}

/// GitHub in memory: tests say what it answers, and a dispatched run ends as they chose at its second look.
#[derive(Debug, Default)]
pub struct FakeWorkflows {
    told: Mutex<Told>,
}

/// The id of the first run a [`FakeWorkflows`] dispatch starts.
pub const FIRST_FAKE_RUN: i64 = 9001;

impl FakeWorkflows {
    /// GitHub with `head` as the newest commit of `master` and nothing else.
    #[must_use]
    pub fn at(head: &str) -> Self {
        let fake = Self::default();
        fake.set_head(head);
        fake
    }

    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer<T>(&self, read: impl FnOnce(&mut Told) -> T) -> Result<T, GitHostError> {
        let mut told = self.told();
        let answer = if told.down {
            Err(GitHostError::Failed {
                command: "api".to_owned(),
                message: "the fake is down".to_owned(),
            })
        } else {
            Ok(read(&mut told))
        };
        drop(told);
        answer
    }

    /// Moves `master` to `commit`.
    pub fn set_head(&self, commit: &str) {
        commit.clone_into(&mut self.told().head);
    }

    /// Publishes `tag`, built from `commit`.
    pub fn set_newest(&self, tag: &str, commit: &str) {
        self.told().newest = Some(Released {
            tag: tag.to_owned(),
            commit: commit.to_owned(),
        });
    }

    /// Sets the one gate run of `commit`: `state` is `queued`, `in_progress` or how it ended.
    pub fn set_gate(&self, commit: &str, id: i64, state: &str) {
        let run = fake_run(id, "push", state, commit);
        self.told().gates.insert(commit.to_owned(), vec![run]);
    }

    /// Adds a release run in `state`.
    pub fn add_release_run(&self, id: i64, state: &str, commit: &str) {
        let run = fake_run(id, "workflow_dispatch", state, commit);
        self.told().releases.insert(0, run);
    }

    /// Sets the jobs of a run.
    pub fn set_jobs(&self, id: i64, jobs: Vec<Job>) {
        self.told().jobs.insert(id, jobs);
    }

    /// Sets the migration notes the release carries.
    pub fn set_notes(&self, notes: &[&str]) {
        self.told().notes = words(notes);
    }

    /// Lets dispatched runs publish `tag`.
    pub fn will_publish(&self, tag: &str) {
        self.told().ending = Some(Ending::Published(tag.to_owned()));
    }

    /// Lets dispatched runs fail with these jobs.
    pub fn will_fail(&self, jobs: Vec<Job>) {
        self.told().ending = Some(Ending::Failed(jobs));
    }

    /// Whether every read and dispatch fails.
    pub fn set_down(&self, down: bool) {
        self.told().down = down;
    }

    /// What becomes of the next dispatches.
    pub fn takes_dispatch(&self, taking: Taking) {
        self.told().dispatch = taking;
    }

    /// Lets every read of the release runs, one or all, fail once a release was dispatched.
    pub fn go_blind_after_dispatch(&self) {
        self.told().blind = true;
    }

    /// How many dispatches were taken.
    #[must_use]
    pub fn dispatches(&self) -> usize {
        self.told().dispatches
    }
}

fn fake_run(id: i64, event: &str, state: &str, commit: &str) -> Run {
    let over = !matches!(state, "queued" | "in_progress");
    Run {
        id,
        event: event.to_owned(),
        status: if over { "completed" } else { state }.to_owned(),
        conclusion: over.then(|| state.to_owned()),
        url: format!("https://github.test/runs/{id}"),
        head_sha: commit.to_owned(),
    }
}

impl Workflows for FakeWorkflows {
    fn head(&self, _repo: &str) -> Result<String, GitHostError> {
        self.answer(|told| told.head.clone())
    }

    fn newest_release(&self, _repo: &str) -> Result<Option<Released>, GitHostError> {
        self.answer(|told| told.newest.clone())
    }

    fn gate_runs(&self, _repo: &str, commit: &str) -> Result<Vec<Run>, GitHostError> {
        self.answer(|told| told.gates.get(commit).cloned().unwrap_or_default())
    }

    fn release_runs(&self, _repo: &str) -> Result<Vec<Run>, GitHostError> {
        self.answer(|told| (!(told.blind && told.dispatches > 0)).then(|| told.releases.clone()))?
            .ok_or_else(|| GitHostError::Failed {
                command: "run list".to_owned(),
                message: "the fake went blind".to_owned(),
            })
    }

    fn run(&self, _repo: &str, id: i64) -> Result<Run, GitHostError> {
        let found = self.answer(|told| {
            let at = told.releases.iter().position(|run| run.id == id)?;
            let seen = told.releases.get(at)?.clone();
            if !seen.is_over()
                && let Some(ending) = told.ending.clone()
            {
                let state = match ending {
                    Ending::Published(tag) => {
                        told.newest = Some(Released {
                            tag,
                            commit: seen.head_sha.clone(),
                        });
                        "success"
                    }
                    Ending::Failed(jobs) => {
                        told.jobs.insert(id, jobs);
                        "failure"
                    }
                };
                let ended = fake_run(id, &seen.event, state, &seen.head_sha);
                if let Some(slot) = told.releases.get_mut(at) {
                    *slot = ended;
                }
            }
            Some(seen)
        })?;
        found.ok_or_else(|| GitHostError::Failed {
            command: format!("run view {id}"),
            message: "HTTP 404".to_owned(),
        })
    }

    fn jobs(&self, _repo: &str, id: i64) -> Result<Vec<Job>, GitHostError> {
        self.answer(|told| told.jobs.get(&id).cloned().unwrap_or_default())
    }

    fn added_notes(
        &self,
        _repo: &str,
        _from: Option<&str>,
        _to: &str,
    ) -> Result<Vec<String>, GitHostError> {
        self.answer(|told| told.notes.clone())
    }

    fn dispatch(&self, _repo: &str) -> Result<(), GitHostError> {
        let taking = self.answer(|told| {
            let taking = told.dispatch;
            if taking != Taking::Refused {
                let id =
                    FIRST_FAKE_RUN.saturating_add_unsigned(told.dispatches.try_into().unwrap_or(0));
                told.dispatches += 1;
                if taking != Taking::Hidden {
                    let run = fake_run(id, "workflow_dispatch", "in_progress", &told.head);
                    told.releases.insert(0, run);
                }
            }
            taking
        })?;
        let message = match taking {
            Taking::Shown | Taking::Hidden => return Ok(()),
            Taking::AnswerLost => "timed out",
            Taking::Refused => "HTTP 403",
        };
        Err(GitHostError::Failed {
            command: format!("workflow run {WORKFLOW}"),
            message: message.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn runs_and_jobs_read_as_github_writes_them() {
        let runs: Vec<Run> = parsed(
            r#"[{"conclusion":"","databaseId":51082198330,"event":"push","headSha":"e5366a90","status":"in_progress",
                "url":"https://github.com/o/r/actions/runs/51082198330"}]"#,
            "run list",
        )
        .unwrap();
        let run = runs.first().unwrap();
        assert_eq!(run.id, 51_082_198_330, "the id");
        assert!(!run.is_over() && !run.succeeded(), "still running");
        let answer: Jobs = parsed(
            r#"{"total_count":1,"jobs":[{"id":1,"name":"macos","status":"completed","conclusion":"cancelled",
                "runner_name":"","created_at":"2026-12-22T14:27:28Z","completed_at":"2026-12-22T14:42:29Z","steps":[]}]}"#,
            "api",
        )
        .unwrap();
        assert!(
            headwork_core::release::lacked_runners(&answer.jobs),
            "no runner took it"
        );
        let null: Jobs = parsed(
            r#"{"jobs":[{"name":"gate","conclusion":null,"runner_name":null,"completed_at":null}]}"#,
            "api",
        )
        .unwrap();
        assert_eq!(null.jobs.len(), 1, "nulls are read");
    }

    #[test]
    fn a_404_is_nothing_there_and_any_other_failure_is_one() {
        let failed = |message: &str| {
            Err::<(), _>(GitHostError::Failed {
                command: "api".to_owned(),
                message: message.to_owned(),
            })
        };
        assert!(
            some_if_found(failed("gh: Not Found (HTTP 404)"))
                .unwrap()
                .is_none(),
            "missing"
        );
        assert!(some_if_found(failed("HTTP 502")).is_err(), "an outage");
    }
}
