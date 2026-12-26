//! A task's pull requests, as close and the tick both look them up: a task may deliver in several, and a worker may
//! rename its branch, so the stored branch alone does not find them.

use std::path::PathBuf;

use anyhow::Result;
use headwork_adapters::git::{GitHost, GitHostError, PrInfo, PrState};
use headwork_core::TaskState;
use headwork_core::guard::DEFAULT_BRANCHES;
use headwork_core::lifecycle::PrEnd;
use headwork_store::{PrSeen, RecordedPr, Store, Task};

use super::hook::{Git, GitProbe};
use super::{Env, slashed};

/// Where a task's pull requests stand together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrLookup {
    /// Every pull request found, oldest recorded first; those the worker reported come after the others, in the
    /// order of their latest report, so a pull request reported last decides.
    pub seen: Vec<PrInfo>,
}

impl PrLookup {
    /// Any open one makes the task's end [`PrEnd::Open`]; else the newest one decides, [`PrEnd::Merged`] or
    /// [`PrEnd::Closed`], so a later pull request closed without a merge does not read as merged; else [`PrEnd::None`].
    #[must_use]
    pub fn end(&self) -> PrEnd {
        self.pick().map_or(PrEnd::None, |(end, _)| end)
    }

    /// The pull request that decides [`Self::end`]: the newest open one, else the newest.
    #[must_use]
    pub fn deciding(&self) -> Option<&PrInfo> {
        self.pick().map(|(_, pr)| pr)
    }

    fn pick(&self) -> Option<(PrEnd, &PrInfo)> {
        let open = self.seen.iter().rev().find(|pr| pr.state == PrState::Open);
        open.or_else(|| self.seen.last()).map(|pr| {
            let end = match pr.state {
                PrState::Open => PrEnd::Open,
                PrState::Merged => PrEnd::Merged,
                PrState::Closed => PrEnd::Closed,
            };
            (end, pr)
        })
    }
}

/// Whether the host says the pull request was opened before the task was queued at `queued_at`.
///
/// Such a pull request belongs to an earlier task whose branch had the same name. Compared to the second; a time
/// missing on either side is never before.
#[must_use]
pub fn opened_before(pr: &PrInfo, queued_at: &str) -> bool {
    let second = |time: &str| time.get(..19).map(str::to_owned);
    match (pr.created_at.as_deref().and_then(second), second(queued_at)) {
        (Some(opened), Some(queued)) => opened < queued,
        _ => false,
    }
}

/// Asks the git host now for the task's pull requests and records each.
///
/// It reads those recorded for the task (reported by the worker or seen before), the one of its worktree's stored
/// branch and the one of the branch checked out in its folder. A recorded pull request already merged is not asked
/// again: a merge is final. A branch's pull request opened before the task was queued is an earlier task's and is left
/// out. A closed task is asked only about its recorded pull requests not merged yet (a queued task may wait on them),
/// never about its branches, whose names a later task may reuse. A task in the main checkout has none.
///
/// One the user counted as closed because the host could not resolve it stays closed while that lasts, and the branches of
/// that repository then have no pull request instead of failing the lookup (event `pr-lookup-past-lost`, once per task). Any
/// other one the host cannot resolve fails it (`docs/decisions/2026-12-26-lost-pull-requests-written-off.md`).
///
/// # Errors
///
/// Fails when the store or the git host fails, including a recorded URL the host cannot resolve.
pub fn lookup(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
) -> Result<PrLookup> {
    look_up(store, env, git, task, false).map(|(found, _)| found)
}

/// The event of a lookup that went on past a lost repository, because the user counted its pull request as closed.
pub const EVENT_PR_LOOKUP_PAST_LOST: &str = "pr-lookup-past-lost";

/// What the host could not resolve in a [`lookup_past_lost`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lost {
    /// The recorded pull requests, those the user counted as closed left out.
    pub prs: Vec<RecordedPr>,
    /// Whether the repository of the task's branches is lost, so a pull request nobody reported stays unseen.
    pub branches: bool,
}

/// [`lookup`] that goes on past every pull request and repository the host cannot resolve, and returns them.
///
/// The rows of those stay as they were. It also reads the recorded pull requests of a task in the main checkout.
///
/// # Errors
///
/// Fails when the store fails or the git host cannot answer for another reason.
pub fn lookup_past_lost(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
) -> Result<Lost> {
    look_up(store, env, git, task, true).map(|(_, lost)| lost)
}

/// Whether `error` says that the host cannot resolve a repository or pull request.
#[must_use]
pub fn is_unresolvable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<GitHostError>()
            .is_some_and(GitHostError::is_unresolvable)
    })
}

fn look_up(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
    past_lost: bool,
) -> Result<(PrLookup, Lost)> {
    let mut seen: Vec<PrInfo> = Vec::new();
    let mut fresh: Vec<PrInfo> = Vec::new();
    let mut lost = Lost::default();
    let mut written_off: Vec<String> = Vec::new();
    if task.in_main && !past_lost {
        return Ok((PrLookup { seen }, lost));
    }
    for recorded in store.recorded_prs(task.id)? {
        if recorded.state == PrState::Merged.as_str() {
            seen.push(as_recorded(recorded, PrState::Merged));
            continue;
        }
        match git.pr_by_url(&recorded.url) {
            Ok(Some(pr)) => {
                if recorded.lost || recorded.written_off {
                    store.pr_found_again(task.id, &recorded.url, pr.url == recorded.url)?;
                }
                seen.push(pr.clone());
                fresh.push(pr);
            }
            Ok(None) => {}
            Err(error) if error.is_unresolvable() && recorded.written_off => {
                written_off.push(recorded.repo.clone());
                seen.push(as_recorded(recorded, PrState::Closed));
            }
            Err(error) if error.is_unresolvable() && past_lost => lost.prs.push(recorded),
            Err(error) => return Err(error.into()),
        }
    }
    if task.state != TaskState::Closed && !task.in_main {
        match branch_prs(store, env, git, task) {
            Ok(found) => {
                for pr in found {
                    if !seen.iter().any(|known| known.url == pr.url) {
                        seen.push(pr.clone());
                        fresh.push(pr);
                    }
                }
            }
            Err(error)
                if is_unresolvable(&error)
                    && (past_lost || in_a_written_off_repository(&error, &written_off)) =>
            {
                lost.branches = true;
                note_past_lost(store, env, task, &written_off, past_lost)?;
            }
            Err(error) => return Err(error),
        }
    }
    let reported = store.reported_pr_urls(task.id)?;
    seen.sort_by_key(|pr| {
        reported
            .iter()
            .position(|url| *url == pr.url)
            .map_or(0, |at| at + 1)
    });
    for pr in &fresh {
        store.record_pr(
            task.id,
            &PrSeen {
                repo: &pr.repo,
                number: pr.number,
                url: &pr.url,
                state: pr.state.as_str(),
            },
            env.actor,
        )?;
        store.record_pr_facts(task.id, &pr.url, &pr.facts)?;
    }
    Ok((PrLookup { seen }, lost))
}

/// A recorded pull request as its row has it, without asking the host.
fn as_recorded(recorded: RecordedPr, state: PrState) -> PrInfo {
    PrInfo {
        repo: recorded.repo,
        number: recorded.number,
        url: recorded.url,
        state,
        created_at: None,
        facts: headwork_core::PrFacts::default(),
    }
}

/// Whether the repository the host says it cannot resolve is one the user wrote a pull request off in. The host names it, so a
/// folder whose `origin` is a fork is judged by the repository its pull requests are in.
fn in_a_written_off_repository(error: &anyhow::Error, written_off: &[String]) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<GitHostError>())
        .filter_map(GitHostError::lost_repository)
        .any(|name| {
            written_off
                .iter()
                .any(|lost| lost.eq_ignore_ascii_case(name))
        })
}

/// Logs once per task that a plain lookup went on past the lost repositories `written_off`; the loop's own lookup tells its
/// session instead.
fn note_past_lost(
    store: &Store,
    env: &Env<'_>,
    task: &Task,
    written_off: &[String],
    past_lost: bool,
) -> Result<()> {
    if past_lost
        || store
            .last_task_event_id(task.id, EVENT_PR_LOOKUP_PAST_LOST)?
            .is_some()
    {
        return Ok(());
    }
    store.append_event(
        env.actor,
        Some(task.id),
        None,
        EVENT_PR_LOOKUP_PAST_LOST,
        &serde_json::json!({ "repositories": written_off }),
    )?;
    Ok(())
}

/// The folder the task's branches are looked up from: its own while it is there, else the main checkout.
fn branch_dir(env: &Env<'_>, task: &Task) -> Result<PathBuf> {
    let dir = env.task_dir(task)?;
    if dir.is_dir() {
        Ok(dir)
    } else {
        env.main_path(task)
    }
}

/// The pull requests of the task's stored branch and of the branch checked out in its folder, those opened before the
/// task left out.
fn branch_prs(store: &Store, env: &Env<'_>, git: &dyn GitHost, task: &Task) -> Result<Vec<PrInfo>> {
    let dir = branch_dir(env, task)?;
    let mut branches = vec![
        store
            .worktree_of(task.id)?
            .map_or_else(|| task.slug().to_string(), |w| w.branch),
    ];
    if let Some(current) = Git.branch(&slashed(&dir))
        && !branches.contains(&current)
        && !DEFAULT_BRANCHES.contains(&current.as_str())
    {
        branches.push(current);
    }
    let mut found: Vec<PrInfo> = Vec::new();
    for branch in &branches {
        if let Some(pr) = git.pr_for_branch(&dir, branch)?
            && !opened_before(&pr, &task.queued_at)
            && !found.iter().any(|known| known.url == pr.url)
        {
            found.push(pr);
        }
    }
    Ok(found)
}

/// The states of the tasks whose pull requests the tick looks up each pass.
pub const LOOKED_UP_STATES: [TaskState; 4] = [
    TaskState::Working,
    TaskState::InReview,
    TaskState::Merged,
    TaskState::Interrupted,
];

/// The recorded pull requests [`lookup`] asks the host about for the tasks `ids`: not merged yet, once each, none for a task
/// in the main checkout.
///
/// A task whose rows cannot be read is left out, so it never stops the lookups of the others.
#[must_use]
pub fn urls_to_look_up(store: &Store, ids: &[headwork_store::TaskId]) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for id in ids {
        if !store.task(*id).is_ok_and(|task| !task.in_main) {
            continue;
        }
        let Ok(recorded_prs) = store.recorded_prs(*id) else {
            continue;
        };
        for recorded in recorded_prs {
            if recorded.state != PrState::Merged.as_str() && !urls.contains(&recorded.url) {
                urls.push(recorded.url);
            }
        }
    }
    urls
}

/// Asks the git host again for the pull requests of queued tasks' ending dependencies not counted merged yet.
///
/// A dependency closed straight from `in_review` then counts once its pull requests merged. A lookup that fails is
/// logged and the dependency keeps waiting.
///
/// # Errors
///
/// Fails when the store fails.
pub fn refresh_dependencies(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Result<()> {
    for id in store.unsettled_dependencies()? {
        let looked = store
            .task(id)
            .map_err(anyhow::Error::from)
            .and_then(|task| lookup(store, env, git, &task));
        if let Err(error) = looked {
            store.append_event(
                env.actor,
                Some(id),
                None,
                "pr-lookup-error",
                &serde_json::json!({ "error": format!("{error:#}") }),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: i64, state: PrState) -> PrInfo {
        PrInfo {
            repo: "o/r".to_owned(),
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state,
            created_at: None,
            facts: headwork_core::PrFacts::default(),
        }
    }

    #[test]
    fn the_end_prefers_an_open_one_then_the_newest() {
        let cases = [
            (vec![], PrEnd::None, None),
            (vec![pr(1, PrState::Closed)], PrEnd::Closed, Some(1)),
            (
                vec![pr(1, PrState::Closed), pr(2, PrState::Merged)],
                PrEnd::Merged,
                Some(2),
            ),
            (
                vec![pr(1, PrState::Merged), pr(2, PrState::Open)],
                PrEnd::Open,
                Some(2),
            ),
            (
                vec![pr(1, PrState::Open), pr(2, PrState::Merged)],
                PrEnd::Open,
                Some(1),
            ),
            (
                vec![pr(1, PrState::Merged), pr(2, PrState::Merged)],
                PrEnd::Merged,
                Some(2),
            ),
            (
                vec![pr(1, PrState::Merged), pr(2, PrState::Closed)],
                PrEnd::Closed,
                Some(2),
            ),
        ];
        for (seen, end, number) in cases {
            let lookup = PrLookup { seen };
            assert_eq!(lookup.end(), end, "{:?}", lookup.seen);
            assert_eq!(
                lookup.deciding().map(|pr| pr.number),
                number,
                "{:?}",
                lookup.seen
            );
        }
    }

    #[test]
    fn a_pull_request_opened_before_the_task_was_queued_is_an_earlier_tasks() {
        let queued = "2026-11-22T08:11:05.502Z";
        let opened = |at: Option<&str>| PrInfo {
            created_at: at.map(str::to_owned),
            ..pr(1, PrState::Merged)
        };
        let cases = [
            (Some("2026-11-21T10:00:00Z"), true),
            (Some("2026-11-22T08:11:04Z"), true),
            (Some("2026-11-22T08:11:05Z"), false),
            (Some("2026-11-22T09:00:00Z"), false),
            (None, false),
            (Some("bad"), false),
        ];
        for (at, before) in cases {
            assert_eq!(opened_before(&opened(at), queued), before, "{at:?}");
        }
        assert!(
            !opened_before(&opened(Some("2026-11-21T10:00:00Z")), "t"),
            "a queue time that is not one"
        );
    }
}
