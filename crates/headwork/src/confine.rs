//! What keeps an eval home's projects inside the home (`docs/operations.md`, "Eval homes").
//!
//! headwork spawns, removes worktrees and fetches over these projects, so every path it would reach through one has to
//! lie inside the home before anything runs: the main checkout and its repository, the worktrees, the remotes and the
//! extra paths a worker may write. [`Home::load_config`] and [`Home::open_store`] ask, so no command starts without it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use headwork_core::config::{
    ProjectConfig, TaskVars, WORKTREE_SCRIPT_NEW, WORKTREE_SCRIPT_REMOVE, WorktreeCommand,
};
use headwork_core::sandbox::local_remote;
use headwork_store::Store;

use crate::home::Home;

/// How long one question to git may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// A slug to fill `worktree_path` with; a real one has no separator either, so it lands beside this one.
const ANY_SLUG: &str = "any-slug";

/// `error` with what gets a refused eval home going again: put right what it names, or make the home anew, which also ends
/// its processes, since no command closes a task over a home that is refused.
pub(crate) fn with_way_out(home: &Home, error: &anyhow::Error) -> anyhow::Error {
    let name = home.root().file_name().unwrap_or_default().display();
    anyhow::anyhow!(
        "{error:#}; put that right, or replace the home with `headwork eval init {name} --force`"
    )
}

/// Refuses the project `name` of the eval home `home` when headwork could reach outside the home through it.
///
/// # Errors
///
/// Fails when the main checkout is the home itself or has no repository of its own inside the home, when a worktree or a
/// remote would lie outside, when a worktree command is not headwork's or the project's own script, when a writable path
/// lies outside, or when it has a `done_check`.
pub(crate) fn check_project(home: &Home, name: &str, project: &ProjectConfig) -> Result<()> {
    let main = home.expand(&project.main);
    let outside = |what: &str, path: &Path| {
        format!(
            "project `{name}` has {what} at {}, outside the eval home {}: an eval home reaches only what lies inside it",
            path.display(),
            home.root().display()
        )
    };
    if !home.contains(&main) {
        bail!(outside("its main checkout", &main));
    }
    let main_text = crate::ops::slashed(&main);
    let vars = TaskVars {
        slug: ANY_SLUG,
        branch: ANY_SLUG,
        main: &main_text,
        worktree: "",
    };
    let worktree = home.expand(&vars.expand(&project.worktree_path)?);
    if !home.contains(&worktree) {
        bail!(outside("its worktrees", &worktree));
    }
    for (command, script) in [
        (&project.worktree_new, WORKTREE_SCRIPT_NEW),
        (&project.worktree_remove, WORKTREE_SCRIPT_REMOVE),
    ] {
        if let WorktreeCommand::Command(line) = command
            && line != script
        {
            bail!(
                "project `{name}` runs `{line}` for its worktrees: over an eval home they are made and removed by headwork \
                 or by the project's own `{script}`"
            );
        }
    }
    for extra in &project.extra_writable {
        let path = home.expand(&extra.path);
        if !home.contains(&path) {
            bail!(outside("a writable path", &path));
        }
    }
    if project.done_check.is_some() {
        bail!("project `{name}` has a `done_check`: an eval home runs none");
    }
    check_repository(home, name, &main)
}

/// Refuses a main checkout whose repository or a remote of it lies outside the home. A folder with no repository of its
/// own is refused too: git would answer for the checkout that holds the home.
fn check_repository(home: &Home, name: &str, main: &Path) -> Result<()> {
    let folders = git(
        main,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ],
    )
    .with_context(|| {
        format!(
            "project `{name}`: {} is not a git checkout; an eval home's project has a repository of its own",
            main.display()
        )
    })?;
    if let Some(folder) = folders
        .lines()
        .map(Path::new)
        .find(|folder| !home.contains(folder))
    {
        bail!(
            "project `{name}` has no repository of its own inside the eval home {}: git answers for {}",
            home.root().display(),
            folder.display()
        );
    }
    for line in git(main, &["remote", "-v"])?.lines() {
        let Some((remote, rest)) = line.split_once('\t') else {
            continue;
        };
        let url = rest
            .strip_suffix(" (fetch)")
            .or_else(|| rest.strip_suffix(" (push)"))
            .unwrap_or(rest);
        let inside = local_remote(url, cfg!(windows))
            .map(|path| main.join(path))
            .is_some_and(|path| home.contains(&path));
        if !inside {
            bail!(
                "project `{name}` has its remote `{remote}` at {url}, outside the eval home {}: an eval home's origins are \
                 folders inside it",
                home.root().display()
            );
        }
    }
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let ran = headwork_adapters::timed::run(
        Command::new("git").arg("-C").arg(dir).args(args),
        GIT_TIMEOUT,
    )
    .with_context(|| format!("running git in {}", dir.display()))?;
    if !ran.success() {
        bail!("git {}: {}", args.join(" "), ran.printed());
    }
    Ok(ran.stdout)
}

/// Refuses an eval home whose store records a worktree outside it, which a close would remove.
///
/// # Errors
///
/// Fails when there is one, or when the store cannot be read.
pub(crate) fn check_worktrees(home: &Home, store: &Store) -> Result<()> {
    for (task, worktree, _) in store.recorded_worktrees()? {
        let path = PathBuf::from(&worktree.path);
        if !home.contains(&path) {
            bail!(
                "the store of the eval home {} records a worktree of task {task} at {}, outside the home: refusing to run \
                 over it",
                home.root().display(),
                path.display()
            );
        }
    }
    Ok(())
}
