//! `headwork eval init`: an eval home under the checkout's `target/headwork-eval/<name>`, where the real lifecycle runs
//! over the home's own projects (`docs/operations.md`, "Eval homes").

use std::path::Path;

use anyhow::{Context, Result, bail};
use headwork_adapters::proc;
use headwork_core::Slug;
use headwork_core::process::START_SLACK_S;
use headwork_core::sandbox::EVAL_DIR;
use headwork_store::Store;

use super::dev::{clear, refuse_link};
use crate::home::Home;

/// What a new eval home's `config.toml` says: nothing but defaults; the runner adds the projects.
const CONFIG: &str = "[machine]\n";

/// The folder of an eval home its projects are put in.
pub const PROJECTS_DIR: &str = "projects";

/// What `eval init` made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Initialized {
    /// The eval home.
    pub home: String,
    /// The one terminal session its panes live in.
    pub session: String,
}

impl Initialized {
    /// The report for people: the home, its session and the line to use it.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "eval home {} (terminal session {})\nput its projects under {}/{PROJECTS_DIR} and use it with:\n  export \
             HEADWORK_HOME={}\n",
            self.home, self.session, self.home, self.home
        )
    }
}

/// Makes the eval home `<checkout>/target/headwork-eval/<name>`.
///
/// It holds a config with no projects, a migrated empty store and an empty `projects` folder. `force` replaces a home of
/// that name that holds anything.
///
/// # Errors
///
/// Fails when the name is not kebab-case, the folder is not an eval home (the checkout's `target` or `headwork-eval`
/// resolves elsewhere), it holds anything and `force` is not given, a process its store recorded still runs, or the config
/// or store cannot be written.
pub fn init(checkout: &Path, name: &str, force: bool) -> Result<Initialized> {
    let name = Slug::new(name)
        .with_context(|| format!("`{name}` is not an eval home name: give a kebab-case one"))?;
    let path = checkout.join("target").join(EVAL_DIR).join(name.as_str());
    refuse_link(&path, "eval home")?;
    let home = Home::at(Some(path.clone()))?;
    let Some(session) = home.eval_session().filter(|_| home.is_eval()) else {
        bail!("{} is not an eval home path", path.display());
    };
    if force {
        refuse_running(&home)?;
    }
    clear(home.root(), force, "eval home")?;
    let projects = home.root().join(PROJECTS_DIR);
    std::fs::create_dir_all(&projects)
        .with_context(|| format!("creating {}", projects.display()))?;
    std::fs::write(home.config_path(), CONFIG)
        .with_context(|| format!("writing {}", home.config_path().display()))?;
    let config = home.load_config()?;
    home.open_store()?
        .sync_projects(&config)
        .context("recording the projects")?;
    Ok(Initialized {
        home: super::slashed(home.root()),
        session,
    })
}

/// Refuses to replace a home whose store recorded a process that still runs: with the store gone nothing could end it.
fn refuse_running(home: &Home) -> Result<()> {
    let path = home.store_path();
    if !path.is_file() {
        return Ok(());
    }
    let store = Store::open_read_only(&path)
        .with_context(|| format!("reading {} before it is replaced", path.display()))?;
    let running = store.recorded_processes()?.into_iter().find(|own| {
        proc::identify(own.pid)
            .is_some_and(|now| now.started.abs_diff(own.started) <= START_SLACK_S)
    });
    if let Some(running) = running {
        bail!(
            "process {} of the eval home {} still runs: close its tasks before replacing the home",
            running.pid,
            home.root().display()
        );
    }
    Ok(())
}
