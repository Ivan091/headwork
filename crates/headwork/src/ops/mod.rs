//! What the commands do, against a store, a config and a [`TerminalHost`], so it can be tested with the fake host.

pub mod actions;
pub mod actions_parse;
pub mod analysis;
pub mod analysis_runner;
pub mod answer;
pub mod backlog;
pub mod board_json;
pub mod build_watch;
mod cause;
pub mod clean;
pub mod close;
mod close_steps;
mod coerce;
pub mod config_file;
pub mod console;
pub mod control;
pub mod dep_view;
pub mod desk_reload;
pub mod dev;
pub mod dev_seed;
pub mod digest;
pub mod dispatch;
pub mod doctor;
pub mod effort;
pub mod entry;
pub mod epic;
pub mod eval;
pub mod exit;
pub mod explore;
pub mod feature_check;
pub mod flags;
pub mod flows;
pub mod gate;
pub mod gh_shim;
pub mod helpers;
mod hidden;
pub mod holds;
pub mod home_lock;
pub mod hook;
pub mod hook_journal;
pub mod identity;
pub mod install;
pub mod installs;
pub mod item_digest;
pub mod items;
pub mod job_hold;
pub mod jobs;
pub mod kanban;
pub mod kept;
pub mod launch;
pub mod launchd;
pub mod limits;
pub mod loop_cycle;
pub mod lost;
pub mod mcp;
pub mod mcp_console;
pub mod mcp_missing;
mod mcp_parity;
mod mcp_release;
pub mod migrate;
pub mod needs_you;
pub mod numbers;
pub mod open;
pub mod outputs;
pub mod park;
pub mod park_lock;
pub mod place;
pub mod plugin_files;
pub mod pr_comments;
pub mod pr_items;
pub mod project;
pub mod proposals;
pub mod propose;
pub mod prs;
pub mod reap;
pub mod recap;
pub mod reference;
pub mod refusal;
pub mod relay;
pub mod release;
pub mod release_notes;
pub mod reload;
pub mod restart;
pub mod resume;
pub mod resume_backlog;
pub mod review;
pub mod review_leftovers;
pub mod review_loop;
pub mod review_settle;
pub mod review_show;
pub mod review_watch;
pub mod review_yield;
pub mod rules;
pub mod sandbox;
pub mod schedule;
pub mod session_procs;
pub mod shadow;
pub mod sidebar;
pub mod snapshot;
pub mod spawn;
pub mod standing;
pub mod status;
pub mod store_backup;
pub mod tick;
pub mod tick_lock;
pub mod tick_loop;
pub mod tick_wake;
pub mod ticket;
pub mod title;
pub mod trust;
pub mod unread;
pub mod update;
pub mod usage;
pub mod wait;
pub mod waiting;
mod wake;
pub mod windowless;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::forge::LocalGit;
use headwork_adapters::git::{FakeGit, Gh, GitHost};
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::host::zellij::{Cli as ZellijCli, LATE_WAIT, OnlySession, Runner, Zellij};
use headwork_adapters::host::{HostError, TerminalHost};
use headwork_adapters::worktree::Worktrees;
use headwork_core::config::{HostChoice, ProjectConfig, TaskVars, ZellijSessions};
use headwork_core::names::ProjectName;
use headwork_core::{Actor, Config};
use headwork_store::{Store, Task};

use crate::home::Home;

/// Everything a command acts with, besides the store.
#[derive(Debug, Clone, Copy)]
pub struct Env<'a> {
    /// The home folder.
    pub home: &'a Home,
    /// The machine config.
    pub config: &'a Config,
    /// The terminal host.
    pub host: &'a dyn TerminalHost,
    /// The `headwork` program that panes run as their launcher.
    pub exe: &'a Path,
    /// Who acts.
    pub actor: Actor,
}

impl Env<'_> {
    /// The project config of a task.
    ///
    /// # Errors
    ///
    /// Fails when the project left the config.
    pub fn project(&self, task: &Task) -> Result<&ProjectConfig> {
        self.config
            .project(task.project())
            .with_context(|| format!("project `{}` is not configured", task.project()))
    }

    /// The project's main checkout.
    ///
    /// # Errors
    ///
    /// Fails when the project left the config.
    pub fn main_path(&self, task: &Task) -> Result<PathBuf> {
        Ok(self.home.expand(&self.project(task)?.main))
    }

    /// Where the task's session runs: its worktree, or the main checkout for a main-only task.
    ///
    /// # Errors
    ///
    /// Fails when the project left the config or its `worktree_path` template is bad.
    pub fn task_dir(&self, task: &Task) -> Result<PathBuf> {
        if task.in_main {
            return self.main_path(task);
        }
        self.worktree_dir(task, task.slug().as_str())
    }

    /// The folder the project's `worktree_path` gives a worktree whose slug and branch are `slug`: the task's own, or a
    /// helper worktree it makes for a part of its work.
    ///
    /// # Errors
    ///
    /// Fails when the project is not configured or the template is bad.
    pub fn worktree_dir(&self, task: &Task, slug: &str) -> Result<PathBuf> {
        self.project_worktree_dir(self.project(task)?, slug)
    }

    /// The folder `project`'s `worktree_path` gives a worktree whose slug and branch are `slug`, for work that has no task
    /// yet.
    ///
    /// # Errors
    ///
    /// Fails when the template is bad.
    pub fn project_worktree_dir(&self, project: &ProjectConfig, slug: &str) -> Result<PathBuf> {
        let main_text = slashed(&self.home.expand(&project.main));
        let vars = TaskVars {
            slug,
            branch: slug,
            main: &main_text,
            worktree: "",
        };
        Ok(self.home.expand(&vars.expand(&project.worktree_path)?))
    }

    /// The shell that runs commands: `[machine] shell`, else Git Bash.
    #[must_use]
    pub fn shell(&self) -> PathBuf {
        headwork_adapters::shell::resolve(self.config.machine.shell.as_deref())
    }

    /// Runs the project's worktree commands.
    ///
    /// # Errors
    ///
    /// Fails when the project left the config.
    pub fn worktrees(&self, task: &Task) -> Result<Worktrees> {
        sandbox::refuse_outside(
            self.home,
            "git and the worktree commands in a project's checkout",
        )?;
        Ok(Worktrees::new(self.shell(), self.main_path(task)?))
    }
}

/// The terminal host: Zellij; the fake one over a sandbox home or a test scratch home.
///
/// A test scratch or eval home whose config says `[machine] host = "process"` gets the [`ProcessHost`], whose programs are
/// ended only through the home's process table.
///
/// An eval home's Zellij is kept to the one session `hw-eval-<name>` ([`OnlySession`]), whatever its config and its store name.
///
/// A test scratch home is one in `target/tmp` whose config names no `host_bin`: no pane is touched and no Claude session starts.
///
/// # Errors
///
/// Never fails today; a host this build cannot drive would.
pub fn host_for(home: &Home, config: &Config) -> Result<Box<dyn TerminalHost>> {
    host_waiting(home, config, LATE_WAIT)
}

/// [`host_for`] for a Claude Code hook, which ends after 15 s with its answer lost: a question the host answers late is not
/// asked again.
///
/// # Errors
///
/// As [`host_for`].
pub fn host_for_hook(home: &Home, config: &Config) -> Result<Box<dyn TerminalHost>> {
    host_waiting(home, config, Duration::ZERO)
}

fn host_waiting(home: &Home, config: &Config, late: Duration) -> Result<Box<dyn TerminalHost>> {
    if config.machine.host == Some(HostChoice::Process) {
        return Ok(Box::new(process_host(home)));
    }
    if home.is_sandbox() || (home.is_test_scratch() && config.machine.host_bin.is_none()) {
        return Ok(Box::new(FakeHost::new()));
    }
    let Some(session) = home.eval_session() else {
        return build_host(config, late, || Ok(home.root().to_path_buf()));
    };
    let runner = OnlySession::new(zellij_cli(config), session.clone());
    Ok(Box::new(
        dressed(runner, config, home.root())
            .with_late_wait(late)
            .with_own_session(session),
    ))
}

fn process_host(home: &Home) -> ProcessHost {
    let owner = home.clone();
    ProcessHost::new(
        home.root().join("host/process"),
        Box::new(move |record| {
            session_procs::table(&owner)
                .end_tree(record)
                .map(drop)
                .map_err(|error| format!("{error:#}"))
        }),
    )
}

/// The terminal host, Zellij, whatever the home: for `doctor`, which never runs over a sandbox home.
///
/// # Errors
///
/// Never fails today; a host this build cannot drive would.
pub fn configured_host(config: &Config) -> Result<Box<dyn TerminalHost>> {
    build_host(config, LATE_WAIT, || {
        Ok(Home::locate()?.root().to_path_buf())
    })
}

fn build_host(
    config: &Config,
    late: Duration,
    home_root: impl FnOnce() -> Result<PathBuf>,
) -> Result<Box<dyn TerminalHost>> {
    let root = home_root()?;
    let grouping = config.machine.zellij_sessions;
    let zellij = dressed(zellij_cli(config), config, &root)
        .with_late_wait(late)
        .with_project_sessions(grouping == ZellijSessions::Project);
    Ok(Box::new(if grouping == ZellijSessions::One {
        zellij.with_one_session()
    } else {
        zellij
    }))
}

fn zellij_cli(config: &Config) -> ZellijCli {
    ZellijCli::locate(config.machine.host_bin.as_deref().map(Path::new))
}

/// Zellij behind `runner` with the labels, projects and sidebar of the home at `root`; the caller sets the grouping.
fn dressed<R: Runner>(runner: R, config: &Config, root: &Path) -> Zellij<R> {
    Zellij::new(runner, root.join("host/zellij"))
        .with_shared_sessions(config.projects.keys().map(ProjectName::as_str))
        .with_sidebar(
            config
                .machine
                .zellij_sidebar
                .then(|| sidebar::of_home(root)),
        )
}

/// Whether `error` comes from a host session whose state is unknown.
///
/// A session that may not be reached is reported by the `hidden-session` finding, one that cannot be read by the
/// `tick-error` of that session.
#[must_use]
pub fn is_unknown(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<HostError>())
        .any(HostError::is_unknown)
}

/// The key, after `tick-error:`, of the one finding about a terminal host that cannot be run.
pub const HOST_ERROR: &str = "host";

/// Whether the failure comes from a terminal host that cannot be run at all ([`HostError::cannot_run`]).
#[must_use]
pub fn host_cannot_run(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<HostError>())
        .any(HostError::cannot_run)
}

/// The git host: `gh`; over an eval home its own local forge; over a sandbox home a fake one in memory that knows no
/// pull request. Neither of the last two asks GitHub.
#[must_use]
pub fn git_host(home: &Home) -> Box<dyn GitHost> {
    if home.is_eval() {
        Box::new(LocalGit::of_home(home.root()))
    } else if home.is_sandbox() {
        Box::new(FakeGit::new())
    } else {
        Box::new(Gh::default())
    }
}

/// A path with forward slashes, as command templates and Git Bash expect.
#[must_use]
pub fn slashed(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A file written in full next to its target and not yet in its place: [`StagedFile::commit`] renames it over the target,
/// and dropping it without a commit removes it.
#[derive(Debug)]
pub struct StagedFile {
    temp: Option<PathBuf>,
    target: PathBuf,
}

impl StagedFile {
    /// Puts the staged file in place of the target.
    ///
    /// # Errors
    ///
    /// Fails when the rename fails; the temp file is removed then.
    pub fn commit(mut self) -> Result<()> {
        let Some(temp) = self.temp.take() else {
            return Ok(());
        };
        std::fs::rename(&temp, &self.target).map_err(|error| {
            drop(std::fs::remove_file(&temp));
            anyhow::Error::new(error).context(format!(
                "replacing {} with {}",
                self.target.display(),
                temp.display()
            ))
        })
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(temp) = self.temp.take() {
            drop(std::fs::remove_file(temp));
        }
    }
}

/// Writes `text` to a temp file next to `path`, named for this process and call so two writers never share one, and
/// returns it ready to be committed.
///
/// # Errors
///
/// Fails when no temp file can be created or written.
pub fn stage_file(path: &Path, text: &str) -> Result<StagedFile> {
    use std::io::Write as _;

    let name = path.file_name().map_or_else(
        || "file".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    for attempt in 0_u32..1000 {
        let temp = path.with_file_name(format!(
            ".{name}.{}-{nanos}-{attempt}.tmp",
            std::process::id()
        ));
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp);
        match opened {
            Ok(mut file) => {
                let staged = StagedFile {
                    temp: Some(temp.clone()),
                    target: path.to_path_buf(),
                };
                file.write_all(text.as_bytes())
                    .with_context(|| format!("writing {}", temp.display()))?;
                return Ok(staged);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", temp.display()));
            }
        }
    }
    bail!("no free temp file name next to {}", path.display())
}

/// The host label of a task's pane: `<project>/<slug>`.
#[must_use]
pub fn label(task: &Task) -> String {
    format!("{}/{}", task.project(), task.slug())
}

/// Turns a time the user typed (`--since`) into an instant in UTC: a span back from now (`90m`, `24h`, `7d`),
/// or an RFC 3339 date and time or a plain date.
pub(crate) fn instant(store: &Store, text: &str) -> Result<String> {
    let text = text.trim();
    let span = text.char_indices().last().and_then(|(at, unit)| {
        let seconds: u64 = match unit {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
        text.get(..at)?
            .parse::<u64>()
            .ok()
            .and_then(|amount| amount.checked_mul(seconds))
    });
    if let Some(seconds) = span {
        return Ok(store.instant_ago(seconds)?);
    }
    match store.instant_of(text)? {
        Some(instant) => Ok(instant),
        None => bail!(
            "cannot read `{text}` as a time: use YYYY-MM-DD, an RFC 3339 date and time, or a span such as 24h or 7d"
        ),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod host_tests {
    use headwork_adapters::host::zellij::ALL_SESSION;
    use headwork_adapters::host::{SidebarState, SidebarStatus, SurfaceId};

    use super::*;

    fn built(machine: &str) -> Box<dyn TerminalHost> {
        let root = crate::test_tmp::tempdir();
        let absent = slashed(&root.path().join("no-zellij.exe"));
        let text = format!("[machine]\nhost_bin = \"{absent}\"\n{machine}");
        let config = Config::parse(&text, "test").unwrap();
        build_host(&config, LATE_WAIT, || Ok(root.path().to_path_buf())).unwrap()
    }

    fn shows(host: &dyn TerminalHost) -> bool {
        let state = SidebarState {
            status: SidebarStatus::Running,
            message: String::new(),
            task: "t".to_owned(),
            project: "p".to_owned(),
        };
        host.show_state(&SurfaceId("hw:1".to_owned()), &state)
            .is_err()
    }

    #[test]
    fn the_config_sets_the_one_session_mode_of_the_host() {
        let one = built("zellij_sessions = \"one\"\n");
        assert_eq!(one.control_session().as_deref(), Some(ALL_SESSION));
        assert_eq!(built("").control_session(), None);
    }

    #[test]
    fn an_eval_home_is_kept_to_its_own_session_whatever_the_config_says() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().join("target/headwork-eval/demo"))).unwrap();
        let absent = slashed(&dir.path().join("no-zellij.exe"));
        for sessions in ["one", "project", "task"] {
            let text =
                format!("[machine]\nhost_bin = \"{absent}\"\nzellij_sessions = \"{sessions}\"\n");
            let config = Config::parse(&text, "test").unwrap();
            let host = host_for(&home, &config).unwrap();
            assert_eq!(
                host.control_session().as_deref(),
                Some("hw-eval-demo"),
                "{sessions}"
            );
            let theirs = SurfaceId("headwork-all:3".to_owned());
            let refused = host.read_screen(&theirs, 5).unwrap_err().to_string();
            assert!(
                refused.contains("kept to the session `hw-eval-demo`"),
                "refused before Zellij is run: {refused}"
            );
        }
    }

    #[test]
    fn an_eval_home_asks_only_its_own_forge() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().join("target/headwork-eval/demo"))).unwrap();
        let found = git_host(&home).pr_by_url("https://github.com/Ivan091/headwork/pull/1");
        let refused = found.unwrap_err().to_string();
        assert!(refused.contains("no other host is asked"), "{refused}");
    }

    #[test]
    fn the_config_gives_the_host_its_sidebar() {
        assert!(
            shows(built("zellij_sidebar = true\n").as_ref()),
            "a state is piped, to a program that is not there"
        );
        assert!(!shows(built("").as_ref()), "nothing is piped");
    }
}
