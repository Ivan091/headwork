//! `headwork dev init`: a sandbox home under the checkout's `target/headwork-dev/<name>` to run a dev build against
//! (`docs/operations.md`, "Sandbox homes").

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::host::fake::FakeHost;
use headwork_core::Actor;
use headwork_core::Slug;
use headwork_core::sandbox::{SANDBOX_DIR, is_sandbox_home};

use super::Env;
use super::dev_seed::{self, APP, DOCS, Seeded};
use crate::home::Home;

/// How long the lookup of the checkout's top folder may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// What `dev init` is asked to do.
#[derive(Debug, Clone, Copy)]
pub struct InitOptions<'a> {
    /// The home's name, kebab-case.
    pub name: &'a str,
    /// Leave the store empty: no demo data.
    pub empty: bool,
    /// Replace a home of that name that holds anything.
    pub force: bool,
}

/// What `dev init` made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Initialized {
    /// The sandbox home.
    pub home: String,
    /// What the demo data holds; `None` with `--empty`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeded: Option<Seeded>,
}

impl Initialized {
    /// The report for people: the home and the lines to use it.
    #[must_use]
    pub fn text(&self) -> String {
        let seeded = self.seeded.map_or_else(
            || "an empty store".to_owned(),
            |seeded| {
                format!(
                    "demo data: {} tasks, {} backlog items",
                    seeded.tasks, seeded.items
                )
            },
        );
        format!(
            "sandbox home {} ({seeded})\nuse it with:\n  export HEADWORK_HOME={}\n  cargo run -p headwork -- board\n",
            self.home, self.home
        )
    }
}

/// The top folder of the git checkout holding `dir`.
///
/// # Errors
///
/// Fails when `git` cannot run or `dir` is not inside a checkout.
pub fn checkout_root(dir: &Path) -> Result<PathBuf> {
    let ran = headwork_adapters::timed::run(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "--show-toplevel"]),
        GIT_TIMEOUT,
    )
    .context("running git to find the checkout")?;
    let top = ran.stdout.trim();
    if !ran.success() || top.is_empty() {
        bail!(
            "{} is not inside a git checkout: run this from the checkout whose build you test",
            dir.display()
        );
    }
    Ok(PathBuf::from(top))
}

/// Makes the sandbox home `<checkout>/target/headwork-dev/<name>`: its config with two demo projects whose main folders
/// lie inside it, its migrated store and, unless `empty`, the demo data.
///
/// # Errors
///
/// Fails when the name is not kebab-case, the folder is not a sandbox home (the checkout's `target` or `headwork-dev`
/// resolves elsewhere), it holds anything and `force` is not given, or the config, store or seed fails.
pub fn init(checkout: &Path, options: InitOptions<'_>) -> Result<Initialized> {
    let name = Slug::new(options.name).with_context(|| {
        format!(
            "`{}` is not a sandbox home name: give a kebab-case one",
            options.name
        )
    })?;
    let path = checkout
        .join("target")
        .join(SANDBOX_DIR)
        .join(name.as_str());
    refuse_link(&path, "sandbox home")?;
    let home = Home::at(Some(path.clone()))?;
    if !home.is_sandbox() || !home.root().to_str().is_some_and(is_sandbox_home) {
        bail!("{} is not a sandbox home path", path.display());
    }
    let root = home.root().to_path_buf();
    clear(&root, options.force, "sandbox home")?;
    let projects = root.join("projects");
    for project in [APP, DOCS] {
        let main = projects.join(project);
        std::fs::create_dir_all(&main).with_context(|| format!("creating {}", main.display()))?;
    }
    std::fs::write(home.config_path(), config_text(&projects))
        .with_context(|| format!("writing {}", home.config_path().display()))?;
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store
        .sync_projects(&config)
        .context("recording the demo projects")?;
    let seeded = if options.empty {
        None
    } else {
        let exe = std::env::current_exe().context("finding the headwork program")?;
        let host = FakeHost::new();
        let env = Env {
            home: &home,
            config: &config,
            host: &host,
            exe: &exe,
            actor: Actor::User,
        };
        Some(dev_seed::seed(&mut store, &env)?)
    };
    Ok(Initialized {
        home: super::slashed(&root),
        seeded,
    })
}

/// Refuses a home to be made at `path` when that is a symbolic link; `noun` names the kind of home.
pub(super) fn refuse_link(path: &Path, noun: &str) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        bail!(
            "{} is a symbolic link: a {noun} is a folder of its own; remove the link by hand",
            path.display()
        );
    }
    Ok(())
}

/// Makes sure `root` is an empty folder: refuses one that holds anything unless `force`, and then removes it, never
/// through a symbolic link; `noun` names the kind of home.
pub(super) fn clear(root: &Path, force: bool, noun: &str) -> Result<()> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", root.display())),
    };
    if !meta.is_dir() {
        bail!(
            "{} exists and is not a folder; remove it by hand",
            root.display()
        );
    }
    let empty = std::fs::read_dir(root)
        .with_context(|| format!("reading {}", root.display()))?
        .next()
        .is_none();
    if empty {
        return Ok(());
    }
    if !force {
        bail!(
            "the {noun} {} holds something already: pass --force to replace it, or pick another name",
            root.display()
        );
    }
    std::fs::remove_dir_all(root).with_context(|| format!("removing {}", root.display()))
}

/// The config of a sandbox home: no host (a sandbox home always runs on the fake one) and the two demo projects with the
/// keys detection does not fill.
fn config_text(projects: &Path) -> String {
    [APP, DOCS].iter().fold(String::from("[machine]\n"), |text, project| {
        let main = super::slashed(&projects.join(project));
        format!("{text}\n[project.{project}]\nmain = \"{main}\"\nallowed_repos = [\"demo/{project}\"]\n")
    })
}
