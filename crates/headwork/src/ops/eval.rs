//! `headwork eval`: eval homes and the runner of the checkout's cases.
//!
//! `eval init` makes an eval home under the checkout's `target/headwork-eval/<name>`, where the real lifecycle runs over
//! the home's own projects (`docs/operations.md`, "Eval homes"). `eval run` plays the checkout's cases in such homes and
//! scores them (`docs/evals.md`).

mod baselines;
mod case;
mod dialog;
mod harness;
mod inject;
mod live;
mod release;
mod report;
mod run;
mod score;
mod suite;
mod user;
mod versions;

pub(crate) use dialog::HOOK_TIMEOUT_S;
pub use dialog::{Patience, answer_dialog};
pub use release::{ReleaseRun, SUPPORT, baseline};
pub use report::{Against, Hygiene, Report, RunResult};
pub use suite::{Options, Tier, suite};

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::proc::{self, ProcessIdentity, RecordedPid};
use headwork_core::Slug;
use headwork_core::process::START_SLACK_S;
use headwork_core::sandbox::EVAL_DIR;
use headwork_store::Store;

use super::dev::{clear, refuse_link};
use crate::home::Home;

/// What a new eval home's `config.toml` says: nothing but defaults; the runner adds the projects.
const CONFIG: &str = "[machine]\n";

/// How long a process of a replaced home may take to be gone after it was ended, and how often to look.
const END_WAIT: Duration = Duration::from_secs(10);
const END_POLL: Duration = Duration::from_millis(50);

/// The folder of an eval home its projects are put in.
pub const PROJECTS_DIR: &str = "projects";

/// The folder of an eval home its programs are installed in.
pub const BIN_DIR: &str = "bin";

/// What `eval init` made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Initialized {
    /// The eval home.
    pub home: String,
    /// The one terminal session its panes live in.
    pub session: String,
    /// Why the store of the home it replaced could not be read, so the processes that one started may still run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unread_store: Option<String>,
}

impl Initialized {
    /// The report for people: the home, its session and the line to use it.
    #[must_use]
    pub fn text(&self) -> String {
        let warning = self.unread_store.as_ref().map_or_else(String::new, |why| {
            format!("the old store could not be read, so what it started may still run: {why}\n")
        });
        format!(
            "{warning}eval home {} (terminal session {})\nput its projects under {}/{PROJECTS_DIR} and use it with:\n  export \
             HEADWORK_HOME={}\n",
            self.home, self.session, self.home, self.home
        )
    }
}

/// Makes the eval home `<checkout>/target/headwork-eval/<name>`.
///
/// It holds a config with no projects, a migrated empty store, an empty `projects` folder and `bin/gh`, a copy of
/// `program` (this `headwork`) that serves as the home's `gh`. `force` replaces a home of that name that holds
/// anything, after ending the processes its store recorded.
///
/// # Errors
///
/// Fails when the name is not kebab-case, the folder is not an eval home (the checkout's `target` or `headwork-eval`
/// resolves elsewhere), it holds anything and `force` is not given, a process its store recorded cannot be
/// ended, or the config or store cannot be written.
pub fn init(checkout: &Path, name: &str, force: bool, program: &Path) -> Result<Initialized> {
    let name = Slug::new(name)
        .with_context(|| format!("`{name}` is not an eval home name: give a kebab-case one"))?;
    let path = checkout.join("target").join(EVAL_DIR).join(name.as_str());
    refuse_link(&path, "eval home")?;
    let home = Home::at(Some(path.clone()))?;
    let Some(session) = home.eval_session().filter(|_| home.is_eval()) else {
        bail!("{} is not an eval home path", path.display());
    };
    let unread_store = if force {
        end_old_session(&home, live::end_session)?;
        end_recorded(&home)?
    } else {
        None
    };
    clear(home.root(), force, "eval home")?;
    let projects = home.root().join(PROJECTS_DIR);
    std::fs::create_dir_all(&projects)
        .with_context(|| format!("creating {}", projects.display()))?;
    let bin = home.root().join(BIN_DIR);
    std::fs::create_dir_all(&bin).with_context(|| format!("creating {}", bin.display()))?;
    let shim = bin.join(format!("gh{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(program, &shim)
        .with_context(|| format!("installing the eval gh at {}", shim.display()))?;
    std::fs::write(home.config_path(), CONFIG)
        .with_context(|| format!("writing {}", home.config_path().display()))?;
    let config = home.load_config()?;
    home.open_store()?
        .sync_projects(&config)
        .context("recording the projects")?;
    Ok(Initialized {
        home: super::slashed(home.root()),
        session,
        unread_store,
    })
}

/// Ends with `end` the terminal session of the home about to be replaced, when that home is a live one: only there does a
/// session run real panes that would outlive it.
fn end_old_session(home: &Home, end: impl FnOnce(&Home) -> Result<()>) -> Result<()> {
    if !home.is_live() {
        return Ok(());
    }
    end(home).with_context(|| {
        format!(
            "ending the terminal session {} of the eval home to replace",
            home.eval_session().unwrap_or_default()
        )
    })
}

/// Ends the processes the home's store recorded, since with the store gone nothing could. Returns why the store could not
/// be read, when it could not: a home that broken is replaced all the same, and what it started may still run.
fn end_recorded(home: &Home) -> Result<Option<String>> {
    let path = home.store_path();
    if !path.is_file() {
        return Ok(None);
    }
    let recorded = match Store::recorded_processes_at(&path) {
        Ok(recorded) => recorded,
        Err(error) => return Ok(Some(error.to_string())),
    };
    for own in recorded {
        let same = |now: &ProcessIdentity| now.started.abs_diff(own.started) <= START_SLACK_S;
        let Some(identity) = proc::identify(own.pid).filter(same) else {
            continue;
        };
        proc::end_recorded_tree(&RecordedPid {
            pid: own.pid,
            identity: Some(identity),
            recorded_at: None,
        })
        .with_context(|| {
            format!(
                "ending process {} of the eval home {}",
                own.pid,
                home.root().display()
            )
        })?;
        let deadline = Instant::now() + END_WAIT;
        while proc::identify(own.pid).as_ref().is_some_and(same) && Instant::now() < deadline {
            std::thread::sleep(END_POLL);
        }
    }
    Ok(None)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn only_a_live_home_has_its_terminal_session_ended_and_a_failure_names_it() {
        let dir = tempdir();
        let root = dir.path().join("target").join(EVAL_DIR).join("old");
        std::fs::create_dir_all(&root).unwrap();
        let home = Home::at(Some(root.clone())).unwrap();
        end_old_session(&home, |_| anyhow::bail!("never called")).unwrap();
        std::fs::write(root.join(crate::home::LIVE_MARKER), "").unwrap();
        let mut called = false;
        end_old_session(&home, |_| {
            called = true;
            Ok(())
        })
        .unwrap();
        assert!(called, "a live home");
        let failed = end_old_session(&home, |_| anyhow::bail!("still there")).unwrap_err();
        let failed = format!("{failed:#}");
        assert!(failed.contains("hw-eval-old"), "{failed}");
        assert!(failed.contains("still there"), "{failed}");
    }
}
