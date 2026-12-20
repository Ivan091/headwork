//! The install fact behind an `installed` dependency edge (`docs/backlog.md`, "Dependencies").
//!
//! An edge that needs the install is met when its dependency is done and the dependency's merge commit is an ancestor of the
//! commit of the installed headwork. The store keeps no git: this pass reads the merge commit from the git host and the
//! ancestry from the headwork project's main checkout, and tells the store, which lifts the dependents' blocks.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::git::GitHost;
use headwork_adapters::timed;
use headwork_store::{PendingInstall, Store};

use crate::ops::Env;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Refuses an `installed` edge on a dependency that is not in the project headwork installs itself from.
///
/// # Errors
///
/// Fails, naming the project, when `dep_project` is not the configured update project.
pub fn check_installable(env: &Env<'_>, dep: i64, dep_project: &str) -> Result<()> {
    let own = &env.config.update.project;
    if !own.as_str().eq_ignore_ascii_case(dep_project) {
        bail!(
            "#{dep} is in project `{dep_project}`: an `installed` dependency waits for the headwork binary, so it is allowed \
             only on an item of project `{own}`"
        );
    }
    Ok(())
}

/// What one pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settled {
    /// The dependencies whose merge the installed headwork now contains.
    pub installed: Vec<i64>,
    /// The dependencies that were checked and are not installed yet.
    pub waiting: Vec<i64>,
    /// What could not be read, by dependency (`0` for a fact no dependency owns): not installed until it can.
    pub errors: Vec<(i64, String)>,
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

/// Marks each done dependency of an `installed` edge whose merge commit the installed headwork contains.
///
/// It reads each dependency at most once per installed commit: a dependency found not installed is not looked at again until
/// the installed commit changes. A read that fails leaves the dependency not installed and is reported in
/// [`Settled::errors`]; it never fails the pass.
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
            "no installed headwork commit is known: no `update-installed` event names one and this build has none".to_owned(),
        ));
        return Ok(settled);
    };
    for dep in pending {
        if let Some(error) = &dep.recent_error {
            settled.errors.push((dep.item, error.clone()));
            continue;
        }
        if dep.checked_for.as_deref() == Some(installed.as_str()) {
            settled.waiting.push(dep.item);
            continue;
        }
        match check_one(store, env, git, &dep, &installed) {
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
                store.note_install_check(dep.item, None, Some(&installed))?;
                settled.waiting.push(dep.item);
            }
            Err(error) => {
                let message = format!("{error:#}");
                store.note_install_failure(dep.item, &message)?;
                settled.errors.push((dep.item, message));
            }
        }
    }
    Ok(settled)
}

fn check_one(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    dep: &PendingInstall,
    installed: &str,
) -> Result<bool> {
    let merge = if let Some(commit) = &dep.merge_commit {
        commit.clone()
    } else {
        let commit = merge_commit(store, git, dep)?;
        store.note_install_check(dep.item, Some(&commit), None)?;
        commit
    };
    let own = &env.config.update.project;
    let project = env
        .config
        .project(own)
        .with_context(|| format!("project `{own}` is not configured"))?;
    let main = env.home.expand(&project.main);
    is_ancestor(&main, &merge, installed)
}

fn merge_commit(store: &Store, git: &dyn GitHost, dep: &PendingInstall) -> Result<String> {
    let task = dep
        .task
        .with_context(|| format!("item #{} has no task, so no merged pull request", dep.item))?;
    let merged = store
        .recorded_prs(task)?
        .into_iter()
        .rfind(|pr| pr.state == "merged")
        .with_context(|| format!("item #{} has no merged pull request recorded", dep.item))?;
    git.pr_merge_commit(&merged.url)
        .with_context(|| format!("the merge commit of {} cannot be read", merged.url))?
        .with_context(|| format!("the host names no merge commit for {}", merged.url))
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
