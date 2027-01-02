//! The install fact behind an `installed` dependency edge (`docs/backlog.md`, "Dependencies").
//!
//! An edge that needs the install is met when its dependency is done and the merge commit of each of its merged pull requests
//! in the headwork repository is an ancestor of the commit of the installed headwork. The store keeps no git: this pass reads
//! the merge commits from the git host and the
//! ancestry from the headwork project's main checkout, and tells the store, which lifts the dependents' blocks.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::git::GitHost;
use headwork_adapters::timed;
use headwork_core::backlog::{BacklogItem, ItemKind};
use headwork_store::{PendingInstall, Store};

use crate::ops::Env;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Refuses an `installed` edge on an epic, or on a dependency that is not in the project headwork installs itself from.
///
/// # Errors
///
/// Fails, naming the dependency, when it is an epic, and naming its project when that is not the configured update project.
pub fn check_installable(env: &Env<'_>, dep: &BacklogItem) -> Result<()> {
    if dep.kind == ItemKind::Epic {
        bail!(
            "#{} is an epic: an `installed` dependency waits for the merges of one item; name the child item that is needed",
            dep.id
        );
    }
    let own = &env.config.update.project;
    let (dep, dep_project) = (dep.id, dep.draft.project.as_str());
    if !own.as_str().eq_ignore_ascii_case(dep_project) {
        bail!(
            "#{dep} is in project `{dep_project}`: an `installed` dependency waits for the headwork binary, so it is allowed \
             only on an item of project `{own}`; name it in `after` instead, which waits for its merge"
        );
    }
    Ok(())
}

/// What one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settled {
    /// The dependencies whose merges the installed headwork now contains.
    pub installed: Vec<i64>,
    /// The dependencies that were checked and are not installed yet.
    pub waiting: Vec<i64>,
    /// What keeps a dependency from being checked, by dependency (`0` for a fact no dependency owns).
    pub errors: Vec<(i64, InstallError)>,
}

/// Why a dependency cannot be known to be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// The host, git or the configuration could not answer: tried again later.
    Unreadable(String),
    /// The done dependency has no merged pull request in the headwork repository, so nothing can ever be installed for it.
    NoMergedPr {
        /// The items that wait for it.
        waiting: Vec<i64>,
    },
}

/// The installed commit: the newest `update-installed` event's, else the running build's.
///
/// # Errors
///
/// Returns the store's read error.
pub fn installed_commit(store: &Store) -> Result<Option<String>> {
    Ok(store
        .installed_commit()?
        .or_else(|| crate::version::commit().map(str::to_owned)))
}

/// Marks each done dependency of an `installed` edge whose merge commits the installed headwork all contains.
///
/// It checks each dependency at most once per installed commit: a dependency found not installed is not looked at again until
/// the installed commit changes or it has another merged pull request. A read that fails leaves the dependency not installed and
/// is reported in [`Settled::errors`]; it never fails the pass.
///
/// # Errors
///
/// Returns the store's error.
pub fn settle(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Result<Settled> {
    let mut settled = Settled::default();
    let pending = store.installs_pending()?;
    if pending.is_empty() {
        return Ok(settled);
    }
    let Some(installed) = installed_commit(store)? else {
        settled.errors.push((
            0,
            InstallError::Unreadable(
                "no installed headwork commit is known: no `update-installed` event names one and this build has none".to_owned(),
            ),
        ));
        return Ok(settled);
    };
    let Some(repo) = env.config.update_repo() else {
        settled.errors.push((
            0,
            InstallError::Unreadable(
                "`[update] project` has no `allowed_repos` entry to find merged pull requests in"
                    .to_owned(),
            ),
        ));
        return Ok(settled);
    };
    for dep in pending {
        let item = dep.item;
        if let Err(error) = settle_one(
            store,
            env,
            git,
            dep,
            (repo.as_str(), &installed),
            &mut settled,
        ) {
            settled
                .errors
                .push((item, InstallError::Unreadable(format!("{error:#}"))));
        }
    }
    Ok(settled)
}

fn settle_one(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    dep: PendingInstall,
    (repo, installed): (&str, &str),
    settled: &mut Settled,
) -> Result<()> {
    let urls = store.merged_pr_urls(dep.item, repo)?;
    if urls.is_empty() {
        settled.errors.push((
            dep.item,
            InstallError::NoMergedPr {
                waiting: dep.waiting,
            },
        ));
        return Ok(());
    }
    if let Some(error) = &dep.recent_error {
        settled
            .errors
            .push((dep.item, InstallError::Unreadable(error.clone())));
        return Ok(());
    }
    if dep.checked_for.as_deref() == Some(installed) && dep.merge_commits.len() == urls.len() {
        settled.waiting.push(dep.item);
        return Ok(());
    }
    match check_one(store, env, git, &dep, &urls, installed) {
        Ok(true) => {
            store.mark_dependency_installed(dep.item, env.actor)?;
            store.append_event(
                env.actor,
                None,
                None,
                "dependency-installed",
                &serde_json::json!({ "item": dep.item, "installed": installed }),
            )?;
            settled.installed.push(dep.item);
        }
        Ok(false) => {
            store.note_install_check(dep.item, None, Some(installed))?;
            settled.waiting.push(dep.item);
        }
        Err(error) => {
            let message = format!("{error:#}");
            store.note_install_failure(dep.item, &message)?;
            settled
                .errors
                .push((dep.item, InstallError::Unreadable(message)));
        }
    }
    Ok(())
}

fn check_one(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    dep: &PendingInstall,
    urls: &[String],
    installed: &str,
) -> Result<bool> {
    let merges = if dep.merge_commits.len() == urls.len() {
        dep.merge_commits.clone()
    } else {
        let commits = urls
            .iter()
            .map(|url| merge_commit(git, url))
            .collect::<Result<Vec<_>>>()?;
        store.note_install_check(dep.item, Some(&commits), None)?;
        commits
    };
    let own = &env.config.update.project;
    let project = env
        .config
        .project(own)
        .with_context(|| format!("project `{own}` is not configured"))?;
    let main = env.home.expand(&project.main);
    for merge in &merges {
        if !is_ancestor(&main, merge, installed)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn merge_commit(git: &dyn GitHost, url: &str) -> Result<String> {
    git.pr_merge_commit(url)
        .with_context(|| format!("the merge commit of {url} cannot be read"))?
        .with_context(|| format!("the host names no merge commit for {url}"))
}

/// Whether `commit` is an ancestor of `installed` in the checkout `main`.
///
/// # Errors
///
/// Fails when git cannot answer yes or no: it does not start, times out, or does not know a commit.
pub fn is_ancestor(main: &Path, commit: &str, installed: &str) -> Result<bool> {
    let mut command = Command::new("git");
    command
        .args(["merge-base", "--is-ancestor", commit, installed])
        .current_dir(main)
        .env("GIT_TERMINAL_PROMPT", "0");
    let ran = timed::run(&mut command, GIT_TIMEOUT)
        .with_context(|| format!("git merge-base cannot run in {}", main.display()))?;
    match ran.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "git merge-base --is-ancestor {commit} {installed} failed in {}: {}",
            main.display(),
            ran.printed()
        ),
    }
}
