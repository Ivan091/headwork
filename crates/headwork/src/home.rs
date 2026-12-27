//! The headwork home folder: `config.toml`, `state.db`, briefs and the machine's projects.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_core::config::HostChoice;
use headwork_core::config::RetiredHit;
use headwork_core::config::expand_home;
use headwork_core::sandbox::{eval_session, is_eval_home, is_misnamed_eval_home, is_sandbox_home};
use headwork_core::{Actor, Config, TaskName};
use headwork_store::{Migrate, Store, StoreError};
use sha2::{Digest, Sha256};

/// The environment variable that overrides the home folder.
pub const HOME_VAR: &str = headwork_adapters::runtime::ENV_HOME;

/// The environment variable that names Claude Code's state file instead of the usual place; tests point it at a
/// temporary file.
pub const CLAUDE_JSON_VAR: &str = "HEADWORK_CLAUDE_JSON";

/// The environment variable that names the user's Claude folder (`settings.json`) instead of the usual place; tests
/// point it at a temporary folder.
pub const CLAUDE_DIR_VAR: &str = "HEADWORK_CLAUDE_DIR";

/// The name of the retired project-local file: a checkout that still holds one is reported and the file ignored.
pub const OVERLAY_FILE: &str = ".headwork.toml";

/// The file that marks an eval home whose sessions are the real `claude`, written by `eval run --tier live`.
pub const LIVE_MARKER: &str = "live";

/// What a home may do, told by its path alone ([`headwork_core::sandbox`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeClass {
    Ordinary,
    Sandbox,
    Eval,
}

impl HomeClass {
    fn of(path: &Path) -> Self {
        match path.to_str() {
            Some(path) if is_sandbox_home(path) => Self::Sandbox,
            Some(path) if is_eval_home(path) => Self::Eval,
            Some(_) | None => Self::Ordinary,
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Ordinary => "home",
            Self::Sandbox => "sandbox home",
            Self::Eval => "eval home",
        }
    }
}

/// How long a claimed close may take before it is logged as `close-slow`.
const SLOW_CLOSE: Duration = Duration::from_secs(10);

/// A located home folder.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
    user_dir: PathBuf,
    claude_json: PathBuf,
    claude_dir: PathBuf,
    class: HomeClass,
    whereabouts: Whereabouts,
    slow_close: Duration,
}

impl Home {
    /// `$HEADWORK_HOME`, else `~/.headwork`.
    ///
    /// # Errors
    ///
    /// Fails when the user's home folder is unknown.
    pub fn locate() -> Result<Self> {
        let root = std::env::var_os(HOME_VAR).map(PathBuf::from);
        Self::at(root)
    }

    /// The home at `root`, else as [`Home::locate`] finds it.
    ///
    /// A home whose path, as written or as it resolves, is a sandbox home or an eval home ([`headwork_core::sandbox`]) is
    /// that resolved path, of that class ([`Home::is_sandbox`], [`Home::is_eval`]), with Claude Code's state file and the
    /// user's Claude folder inside it.
    ///
    /// # Errors
    ///
    /// Fails when the user's home folder is unknown, when `root` is written as a sandbox or eval home but resolves (through
    /// a symbolic link) to a folder that is not one, when it lies among the eval homes under a name they do not take, or
    /// when such a home holds a link to a file outside it.
    pub fn at(root: Option<PathBuf>) -> Result<Self> {
        let user_dir = std::env::home_dir().context("the user's home folder is unknown")?;
        let root = root.unwrap_or_else(|| {
            std::env::var_os(HOME_VAR).map_or_else(|| user_dir.join(".headwork"), PathBuf::from)
        });
        let (root, class) = classed_root(root)?;
        if class != HomeClass::Ordinary {
            refuse_links_inside(&root, class)?;
            return Ok(Self {
                claude_json: root.join("claude/.claude.json"),
                claude_dir: root.join("claude"),
                root,
                whereabouts: Whereabouts::of(&user_dir),
                user_dir,
                class,
                slow_close: SLOW_CLOSE,
            });
        }
        let claude_json = std::env::var_os(CLAUDE_JSON_VAR)
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("CLAUDE_CONFIG_DIR")
                    .map(|dir| PathBuf::from(dir).join(".claude.json"))
            })
            .unwrap_or_else(|| user_dir.join(".claude.json"));
        let claude_dir = std::env::var_os(CLAUDE_DIR_VAR)
            .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR"))
            .map_or_else(|| user_dir.join(".claude"), PathBuf::from);
        Ok(Self {
            root,
            whereabouts: Whereabouts::of(&user_dir),
            user_dir,
            claude_json,
            claude_dir,
            class,
            slow_close: SLOW_CLOSE,
        })
    }

    /// Whether this home is a sandbox home: a throwaway store a dev build runs against, where the binary runs only the
    /// commands that stay inside the store, with the fake terminal and git hosts, as the user (`docs/operations.md`,
    /// "Sandbox homes").
    #[must_use]
    pub const fn is_sandbox(&self) -> bool {
        matches!(self.class, HomeClass::Sandbox)
    }

    /// Whether this home is an eval home: one where the real lifecycle runs, but only over its own projects, in its own
    /// terminal session, ending only processes its store recorded (`docs/operations.md`, "Eval homes").
    #[must_use]
    pub const fn is_eval(&self) -> bool {
        matches!(self.class, HomeClass::Eval)
    }

    /// Whether this home is an eval home whose sessions are the real `claude` ([`LIVE_MARKER`]): they need the login token,
    /// and a hook answers their dialogs.
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.is_eval() && self.root.join(LIVE_MARKER).is_file()
    }

    /// Whether this home is confined to its own folder, a sandbox or an eval home: what belongs to the machine (the
    /// installed build, its schedule, gate slots, migrations, desks) is not its business.
    #[must_use]
    pub const fn is_confined(&self) -> bool {
        self.is_sandbox() || self.is_eval()
    }

    /// The terminal session an eval home's panes live in, `hw-eval-<name>`; `None` for any other home.
    #[must_use]
    pub fn eval_session(&self) -> Option<String> {
        self.root.to_str().and_then(eval_session)
    }

    /// Whether `path`, relative to the current folder when it is not absolute, lies inside this home once symbolic links are
    /// followed. The home itself does not.
    #[must_use]
    pub fn contains(&self, path: &Path) -> bool {
        resolved(path).is_some_and(|path| path != self.root && path.starts_with(&self.root))
    }

    /// Whether the home sits in a `target/tmp` folder, where the test suite keeps its temporary homes: over it the terminal
    /// host is the fake one, so a test run never opens a pane or starts a Claude session.
    #[must_use]
    pub fn is_test_scratch(&self) -> bool {
        let parts: Vec<_> = self.root.components().collect();
        parts
            .windows(2)
            .any(|pair| pair[0].as_os_str() == "target" && pair[1].as_os_str() == "tmp")
    }

    /// The same home with Claude Code's state file somewhere else.
    #[must_use]
    pub fn with_claude_json(mut self, file: PathBuf) -> Self {
        self.claude_json = file;
        self
    }

    /// The same home with the user's Claude folder somewhere else.
    #[must_use]
    pub fn with_claude_dir(mut self, dir: PathBuf) -> Self {
        self.claude_dir = dir;
        self
    }

    /// The same home with another limit above which a close is logged as slow.
    #[must_use]
    pub const fn with_slow_close(mut self, slow: Duration) -> Self {
        self.slow_close = slow;
        self
    }

    /// How long a claimed close may take before it is logged as `close-slow`.
    #[must_use]
    pub const fn slow_close(&self) -> Duration {
        self.slow_close
    }

    /// The user's Claude folder, which holds `settings.json`: `$HEADWORK_CLAUDE_DIR`, else `$CLAUDE_CONFIG_DIR`, else
    /// `~/.claude`.
    #[must_use]
    pub fn claude_dir(&self) -> &Path {
        &self.claude_dir
    }

    /// Claude Code's state file, where folder trust is kept: `$HEADWORK_CLAUDE_JSON`, else
    /// `$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`.
    #[must_use]
    pub fn claude_json(&self) -> &Path {
        &self.claude_json
    }

    /// The home folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Expands a leading `~` in a configured path.
    #[must_use]
    pub fn expand(&self, path: &str) -> PathBuf {
        expand_home(path, &self.user_dir)
    }

    /// Where a task's brief is kept.
    #[must_use]
    pub fn brief_path(&self, name: &TaskName) -> PathBuf {
        self.root.join("briefs").join(format!("{name}.md"))
    }

    /// Where a task's handoff is kept: the recap its next session reads.
    #[must_use]
    pub fn handoff_path(&self, name: &TaskName) -> PathBuf {
        self.root.join("handoffs").join(format!("{name}.md"))
    }

    /// Where the summary of a resume is written.
    #[must_use]
    pub fn recaps_dir(&self) -> PathBuf {
        self.root.join("recaps")
    }

    /// Where registered jobs write their output.
    #[must_use]
    pub fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    /// The machine configuration file.
    #[must_use]
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// The text of `config.toml`; a missing file is an empty text, which is the defaults.
    ///
    /// # Errors
    ///
    /// Fails when the file exists and cannot be read.
    pub fn config_text(&self) -> Result<String> {
        let path = self.config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Like [`Home::load_config`], for a long-running process that already holds a config: a file that has gone missing
    /// (an editor replacing it) is an error, so the caller keeps the last good config.
    ///
    /// # Errors
    ///
    /// Fails when the file is missing, unreadable or invalid.
    pub fn reload_config(&self) -> Result<Config> {
        let path = self.config_path();
        if !path.exists() {
            anyhow::bail!("{} is missing; keeping the last config", path.display());
        }
        self.load_config()
    }

    /// Reads `config.toml` and fills the project keys the repository shows.
    ///
    /// # Errors
    ///
    /// Fails when the file is unreadable or invalid. A missing file gives the defaults with no projects.
    pub fn load_config(&self) -> Result<Config> {
        let path = self.config_path();
        let text = self.config_text()?;
        let (config, retired) = Config::parse_reporting(&text, &path.display().to_string())?;
        self.report_retired(&text, &retired);
        let (config, mut droppable) = self.detect_projects(config)?;
        self.report_ignored_overlays(&text, &config);
        droppable.extend(machine_droppable(&text, &config));
        droppable.extend(price_droppable(&config));
        self.report_droppable(&text, &droppable);
        Ok(config)
    }

    /// Reports the project keys the config sets to what the repository shows anyway, once per config hash, like
    /// [`Home::report_retired`]. Best effort.
    fn report_droppable(&self, text: &str, droppable: &[String]) {
        if droppable.is_empty() {
            return;
        }
        let mut digest = Sha256::new();
        digest.update(text.as_bytes());
        let mut hash = String::new();
        for byte in digest.finalize() {
            let _infallible: std::fmt::Result = write!(hash, "{byte:02x}");
        }
        let marker = self.root.join("config-droppable.seen");
        if std::fs::read_to_string(&marker).is_ok_and(|seen| seen.trim() == hash) {
            return;
        }
        let _ignored = writeln!(
            std::io::stderr(),
            "headwork: config.toml sets keys that change nothing, remove them: {}",
            droppable.join(", ")
        );
        let _ignored = std::fs::write(
            &marker,
            format!(
                "{hash}
"
            ),
        );
    }

    /// Warns once per config hash about each project whose main checkout still holds the retired `.headwork.toml`,
    /// which is ignored. Best effort.
    fn report_ignored_overlays(&self, text: &str, config: &Config) {
        let found: Vec<String> = config
            .projects
            .iter()
            .map(|(name, project)| (name, self.expand(&project.main).join(OVERLAY_FILE)))
            .filter(|(_, file)| file.is_file())
            .map(|(name, file)| format!("{name}: {}", file.display()))
            .collect();
        if found.is_empty() {
            return;
        }
        let mut digest = Sha256::new();
        digest.update(text.as_bytes());
        let mut hash = String::new();
        for byte in digest.finalize() {
            let _infallible: std::fmt::Result = write!(hash, "{byte:02x}");
        }
        let marker = self.root.join("config-overlay.seen");
        if std::fs::read_to_string(&marker).is_ok_and(|seen| seen.trim() == hash) {
            return;
        }
        let _ignored = writeln!(
            std::io::stderr(),
            "headwork: ignored; move its keys to [project.<name>] in config.toml: {}",
            found.join(", ")
        );
        let _ignored = std::fs::write(&marker, format!("{hash}\n"));
    }

    /// Reports the retired keys of a config once per config hash: one `config-retired-key` event per key and one line
    /// on stderr. A marker file beside `config.toml` holds the last hash reported. Best effort: a failure here never
    /// fails the command.
    fn report_retired(&self, text: &str, retired: &[RetiredHit]) {
        if retired.is_empty() {
            return;
        }
        let mut digest = Sha256::new();
        digest.update(text.as_bytes());
        let mut hash = String::new();
        for byte in digest.finalize() {
            let _infallible: std::fmt::Result = write!(hash, "{byte:02x}");
        }
        let marker = self.root.join("config-retired.seen");
        if std::fs::read_to_string(&marker).is_ok_and(|seen| seen.trim() == hash) {
            return;
        }
        if let Ok(store) = self.open_store() {
            for hit in retired {
                let data = serde_json::json!({
                    "key": hit.key,
                    "since": hit.since,
                    "replacement": hit.replacement,
                    "config_hash": hash,
                });
                let _ignored =
                    store.append_event(Actor::Tick, None, None, "config-retired-key", &data);
            }
        }
        let keys: Vec<String> = retired.iter().map(RetiredHit::describe).collect();
        let _ignored = writeln!(
            std::io::stderr(),
            "headwork: config.toml sets retired keys, still accepted: {}",
            keys.join(", ")
        );
        let _ignored = std::fs::write(
            &marker,
            format!(
                "{hash}
"
            ),
        );
    }

    /// Fills the project keys the repository shows and returns the ones the config sets to the same value, as `project.<name>.<key>`.
    fn detect_projects(&self, mut config: Config) -> Result<(Config, Vec<String>)> {
        let mut droppable = Vec::new();
        for (name, project) in &mut config.projects {
            let main = self.expand(&project.main);
            droppable.extend(
                project
                    .apply_detected(&crate::detect::detect(&main))
                    .into_iter()
                    .map(|key| format!("project.{name}.{key}")),
            );
        }
        config.check_update_repo()?;
        Ok((self.confine(config)?, droppable))
    }

    /// The config of a sandbox or eval home with every folder it writes to moved inside the home: the notes
    /// folder exports write to, the gate slots and the store copies; no push outbox is read. A project whose main
    /// checkout lies outside the home is refused, and over an eval home also one whose worktrees, remotes or writable
    /// paths do ([`crate::confine`]); an eval home's config names no shell and no terminal program either. Any other
    /// home's config is left as it is.
    fn confine(&self, mut config: Config) -> Result<Config> {
        if config.machine.host == Some(HostChoice::Process)
            && !(self.is_eval() || (self.is_test_scratch() && !self.is_sandbox()))
        {
            bail!(
                "`[machine] host = \"process\"` is a test double for test scratch and eval homes, and {} is neither: remove it",
                self.root.display()
            );
        }
        if !self.is_confined() {
            return Ok(config);
        }
        let noun = self.class.noun();
        for (name, project) in &config.projects {
            let main = self.expand(&project.main);
            if !resolved(&main).is_some_and(|main| main.starts_with(&self.root)) {
                bail!(
                    "project `{name}` has its main checkout at {}, outside the {noun} {}: a {noun}'s projects live inside it",
                    main.display(),
                    self.root.display()
                );
            }
            if self.is_eval() {
                crate::confine::check_project(self, name.as_str(), project)
                    .map_err(|error| crate::confine::with_way_out(self, &error))?;
            }
        }
        if self.is_eval() {
            config.machine.shell = None;
            if !self.is_test_scratch() {
                config.machine.host_bin = None;
            }
        }
        let inside = |name: &str| crate::ops::slashed(&self.root.join(name));
        config.hooks.brief_writable = vec![inside("notes")];
        config.gates.dir = Some(inside("gates"));
        config.machine.backup_dir = Some(inside("backups"));
        config.machine.push_outbox = None;
        Ok(config)
    }

    /// The store file, `state.db`.
    #[must_use]
    pub fn store_path(&self) -> PathBuf {
        self.root.join("state.db")
    }

    /// The same home with the default home's folder, the installed program and the running program set, so a test
    /// decides [`Home::migrate_policy`] without reading the real ones.
    #[must_use]
    pub fn with_whereabouts(
        mut self,
        default_root: PathBuf,
        installed: PathBuf,
        running: Option<PathBuf>,
    ) -> Self {
        self.whereabouts = Whereabouts {
            default_root,
            installed,
            running,
            count_scratch: false,
        };
        self
    }

    /// The same home counted as the real one even under `target/tmp`, so a test in this process can see the refusal.
    #[must_use]
    pub const fn counting_scratch(mut self) -> Self {
        self.whereabouts.count_scratch = true;
        self
    }

    /// Whether opening this home's store may migrate it: not when it is the default home and the running program is not
    /// the installed one ([`migration_policy`]).
    #[must_use]
    pub fn migrate_policy(&self) -> Migrate {
        let counted =
            self.whereabouts.count_scratch || std::env::var_os(REFUSE_IN_SCRATCH_VAR).is_some();
        let scratch = self.is_test_scratch() && !counted;
        if self.is_confined() || scratch || !self.is_default_home() {
            return migration_policy(false, self.is_confined(), scratch, false);
        }
        migration_policy(true, false, false, self.whereabouts.running_is_installed())
    }

    /// The installed headwork this machine's tick, hooks and MCP server run: `~/.local/bin/headwork`.
    #[must_use]
    pub fn installed_program(&self) -> &Path {
        &self.whereabouts.installed
    }

    /// Whether the running program is the installed headwork.
    #[must_use]
    pub fn running_is_installed(&self) -> bool {
        self.whereabouts.running_is_installed()
    }

    fn is_default_home(&self) -> bool {
        let same = |a: &Path, b: &Path| {
            resolved(a).unwrap_or_else(|| a.to_path_buf())
                == resolved(b).unwrap_or_else(|| b.to_path_buf())
        };
        same(&self.root, &self.whereabouts.default_root)
    }

    /// Opens `state.db`, creating the folder and the database when missing, and migrating it when
    /// [`Home::migrate_policy`] allows.
    ///
    /// # Errors
    ///
    /// Fails when the folder or the database cannot be created or opened, or when the store is behind this build and
    /// this program is not the installed headwork, which the store belongs to. An eval home's store also fails when it
    /// records a worktree outside the home.
    pub fn open_store(&self) -> Result<Store> {
        self.open_store_under(self.migrate_policy())
    }

    /// [`Home::open_store`] for `install`, which has just made `target` the installed program when it is the default one: that
    /// program may migrate the store, as the installed one would.
    ///
    /// # Errors
    ///
    /// As [`Home::open_store`].
    pub fn open_store_after_install(&self, target: &Path) -> Result<Store> {
        let policy = if crate::ops::install::same_file(target, &self.whereabouts.installed) {
            Migrate::Allow
        } else {
            self.migrate_policy()
        };
        self.open_store_under(policy)
    }

    fn open_store_under(&self, policy: Migrate) -> Result<Store> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("creating {}", self.root.display()))?;
        let path = self.store_path();
        match Store::open_with(&path, policy) {
            Err(StoreError::MigrationRefused { found, known }) => {
                bail!("{}", self.whereabouts.refusal(&path, found, known))
            }
            opened => {
                let store = opened.with_context(|| format!("opening {}", path.display()))?;
                if self.is_eval() {
                    crate::confine::check_worktrees(self, &store)
                        .map_err(|error| crate::confine::with_way_out(self, &error))?;
                }
                Ok(store)
            }
        }
    }
}

/// Makes a home under `target/tmp` count for the migration policy, for tests that run the binary.
///
/// It only ever makes the refusal apply more, never less.
pub const REFUSE_IN_SCRATCH_VAR: &str = "HEADWORK_REFUSE_IN_SCRATCH";

/// Whether a store behind this build may be migrated by the running program.
///
/// Only the installed headwork migrates the default home's store, because the tick, the hooks and the MCP server run
/// that one and a store ahead of it would lock them all out. Any other home (a sandbox, test scratch, one the
/// environment names) may be migrated by any build.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the four facts of the decision, each a yes or no, are the table the tests walk"
)]
pub const fn migration_policy(
    default_home: bool,
    sandbox: bool,
    scratch: bool,
    running_is_installed: bool,
) -> Migrate {
    if default_home && !sandbox && !scratch && !running_is_installed {
        Migrate::Refuse
    } else {
        Migrate::Allow
    }
}

/// Where the default home and the installed program are, and which program runs.
#[derive(Debug, Clone)]
struct Whereabouts {
    default_root: PathBuf,
    installed: PathBuf,
    running: Option<PathBuf>,
    count_scratch: bool,
}

impl Whereabouts {
    fn of(user_dir: &Path) -> Self {
        Self {
            default_root: user_dir.join(".headwork"),
            installed: crate::ops::install::installed_program(user_dir),
            running: std::env::current_exe().ok(),
            count_scratch: false,
        }
    }

    fn running_is_installed(&self) -> bool {
        self.running
            .as_deref()
            .is_some_and(|running| crate::ops::install::same_file(running, &self.installed))
    }

    fn refusal(&self, store: &Path, found: i64, known: usize) -> String {
        let running = self.running.as_deref().map_or_else(
            || "this program".to_owned(),
            |path| path.display().to_string(),
        );
        let installed = self.installed.display();
        let installed_version = installed_version(&self.installed)
            .map_or_else(String::new, |version| format!(" ({version})"));
        format!(
            "this program ({running}, {}) is not the installed headwork; {} is at schema {found} and this build would \
             migrate it to {known}, which the installed {installed}{installed_version} could then no longer open; run \
             the installed headwork, install this build (`{running} install`), or point HEADWORK_HOME at a sandbox \
             (`headwork dev init <name>`)",
            crate::version::text(),
            store.display()
        )
    }
}

/// What the program at `path` answers to `--version`, when it answers.
fn installed_version(path: &Path) -> Option<String> {
    let output = std::process::Command::new(path)
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let line = text.lines().next()?.trim();
    (output.status.success() && !line.is_empty()).then(|| line.to_owned())
}

/// `root` as the home runs on it, with its class: a sandbox or eval home when the path as it resolves is one, and then the
/// resolved path. A path written as one that resolves to a home of another class is refused, and so is a folder among the
/// eval homes whose name they do not take.
fn classed_root(root: PathBuf) -> Result<(PathBuf, HomeClass)> {
    let written = HomeClass::of(&root);
    let noun = written.noun();
    let Some(real) = resolved(&root) else {
        if written != HomeClass::Ordinary {
            bail!(
                "{} is written as a {noun} but cannot be resolved: refusing to run over it",
                root.display()
            );
        }
        return Ok((root, HomeClass::Ordinary));
    };
    let class = HomeClass::of(&real);
    if written != HomeClass::Ordinary && class != written {
        bail!(
            "{} is written as a {noun} but resolves to {}, which is not one: refusing to run over it",
            root.display(),
            real.display()
        );
    }
    if real.to_str().is_some_and(is_misnamed_eval_home) {
        bail!(
            "{} lies among the eval homes but its name is not kebab-case: refusing to run over it",
            real.display()
        );
    }
    match class {
        HomeClass::Ordinary => Ok((root, class)),
        HomeClass::Sandbox | HomeClass::Eval => Ok((real, class)),
    }
}

/// How often [`refuse_links_inside`] looks before it takes a hard link for one that leads outside: a build that links its
/// outputs while the home is read shows a link whose other name was not listed yet.
const LINK_LOOKS: u32 = 3;

/// The pause between two of the [`LINK_LOOKS`].
const LINK_PAUSE: Duration = Duration::from_millis(100);

/// A file with more than one hard link: how many it has, how many of them the home holds, and one of them.
struct Linked {
    links: u64,
    inside: u64,
    path: PathBuf,
}

/// Refuses a sandbox or eval home that holds any symbolic link, or a file with a hard link outside it, anywhere inside it:
/// through either, the store, the backlog file or another file headwork writes there could be the user's real one (a
/// `state.db` linked to `~/.headwork/state.db` would take backlog writes as the user's). Hard links that all lie inside the
/// home, as `cargo` and a local `git clone` make them, lead nowhere else and are fine. A home not made yet holds nothing.
fn refuse_links_inside(root: &Path, class: HomeClass) -> Result<()> {
    let noun = class.noun();
    let mut looks = 0;
    loop {
        looks += 1;
        let Some(stray) = link_leading_outside(root, noun)? else {
            return Ok(());
        };
        if looks >= LINK_LOOKS {
            bail!(
                "the {noun} {} holds {}, which has another hard link outside it: a {noun} holds only its own files, refusing \
                 to run over it",
                root.display(),
                stray.display()
            );
        }
        std::thread::sleep(LINK_PAUSE);
    }
}

/// A file under `root` with a hard link that is not under it; fails at a symbolic link.
fn link_leading_outside(root: &Path, noun: &str) -> Result<Option<PathBuf>> {
    let reading = |folder: &Path| format!("reading the {noun}'s folder {}", folder.display());
    let gone = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    let mut linked: std::collections::HashMap<(u64, u64), Linked> =
        std::collections::HashMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if gone(&error) => continue,
            Err(error) => return Err(error).with_context(|| reading(&folder)),
        };
        for entry in entries {
            let entry = entry.with_context(|| reading(&folder))?;
            let path = entry.path();
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) if gone(&error) => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("reading {}", path.display()));
                }
            };
            if meta.file_type().is_symlink() {
                bail!(
                    "the {noun} {} holds the symbolic link {}: a {noun} holds only its own files, refusing to run over it",
                    root.display(),
                    path.display()
                );
            }
            if meta.is_dir() {
                folders.push(path);
            } else if let Some((file, links)) = hard_links(&meta).filter(|(_, links)| *links > 1) {
                linked
                    .entry(file)
                    .or_insert(Linked {
                        links,
                        inside: 0,
                        path,
                    })
                    .inside += 1;
            }
        }
    }
    Ok(linked
        .into_values()
        .find(|file| file.inside < file.links)
        .map(|file| file.path))
}

/// Which file this is (device and inode) and how many hard links it has.
#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the other systems cannot tell, and both share one signature"
)]
fn hard_links(meta: &std::fs::Metadata) -> Option<((u64, u64), u64)> {
    use std::os::unix::fs::MetadataExt as _;
    Some(((meta.dev(), meta.ino()), meta.nlink()))
}

/// Which file this is and how many hard links it has: not readable on stable Rust for Windows, so `None`; a hard link to
/// the real store there stays a gap (`docs/decisions/2026-12-06-sandbox-homes.md`).
#[cfg(not(unix))]
const fn hard_links(_meta: &std::fs::Metadata) -> Option<((u64, u64), u64)> {
    None
}

/// `path` made absolute with its longest existing part resolved (symbolic links followed) and the rest appended as
/// written; `None` when a part that does not exist yet is `.` or `..`, or the path cannot be made absolute.
pub(crate) fn resolved(path: &Path) -> Option<PathBuf> {
    let full = std::path::absolute(path).ok()?;
    let mut rest = Vec::new();
    let mut base = full.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(base) {
            let mut out = without_verbatim_prefix(&real);
            for part in rest.iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        rest.push(base.file_name()?.to_owned());
        base = base.parent()?;
    }
}

/// A canonical Windows path without its `\\?\` prefix, so it reads as the path was written; others unchanged.
fn without_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    text.strip_prefix(r"\\?\")
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

/// The machine keys the config sets to what detection finds anyway: `machine.shell` when it is the shell found without it.
fn machine_droppable(text: &str, config: &Config) -> Vec<String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut droppable = Vec::new();
    let Some(machine) = table.get("machine").and_then(toml::Value::as_table) else {
        return droppable;
    };
    let normal = |path: &str| path.replace('\\', "/").to_lowercase();
    if let Some(shell) = &config.machine.shell
        && machine.contains_key("shell")
        && normal(shell) == normal(&headwork_adapters::shell::default_shell().to_string_lossy())
    {
        droppable.push("machine.shell".to_owned());
    }
    droppable
}

fn price_droppable(config: &Config) -> Vec<String> {
    let prices = &config.usage.prices;
    prices
        .iter()
        .filter(|(name, entry)| {
            headwork_core::usage::UsageConfig::builtin_price(name) == Some(*entry)
                && !prices
                    .keys()
                    .any(|other| other != *name && name.starts_with(other.as_str()))
        })
        .map(|(name, _)| format!("usage.prices.{name}"))
        .collect()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn an_ordinary_home_may_not_name_the_process_host() {
        let dir = crate::test_tmp::tempdir();
        let config = Config::parse("[machine]\nhost = \"process\"\n", "test").unwrap();
        let home = |path: &str| Home::at(Some(dir.path().join(path))).unwrap();
        assert!(
            home("scratch").confine(config.clone()).is_ok(),
            "test scratch"
        );
        let mut eval = home("target/headwork-eval/demo");
        eval.root = PathBuf::from("S:/no-such-folder/target/headwork-eval/demo");
        assert!(
            eval.confine(config.clone()).is_ok(),
            "eval outside target/tmp"
        );
        let mut plain = home("plain");
        plain.root = PathBuf::from("S:/no-such-folder/home");
        let error = plain.confine(config).unwrap_err().to_string();
        assert!(error.contains("test double"), "{error}");
    }

    #[test]
    fn the_policy_refuses_only_the_default_home_run_by_a_program_that_is_not_installed() {
        let table = [
            (true, false, false, false, Migrate::Refuse),
            (true, false, false, true, Migrate::Allow),
            (true, true, false, false, Migrate::Allow),
            (true, false, true, false, Migrate::Allow),
            (false, false, false, false, Migrate::Allow),
            (false, false, false, true, Migrate::Allow),
            (false, true, false, false, Migrate::Allow),
            (false, false, true, false, Migrate::Allow),
        ];
        for (default_home, sandbox, scratch, installed, expected) in table {
            assert_eq!(
                migration_policy(default_home, sandbox, scratch, installed),
                expected,
                "default {default_home}, sandbox {sandbox}, scratch {scratch}, installed {installed}"
            );
        }
    }

    fn sandbox_home() -> (tempfile::TempDir, Home) {
        let dir = folder();
        let root = dir.path().join("target").join("headwork-dev").join("demo");
        std::fs::create_dir_all(&root).unwrap();
        let home = Home::at(Some(root)).unwrap();
        (dir, home)
    }

    #[test]
    fn a_sandbox_home_without_a_config_is_confined_like_an_empty_one() {
        let (_dir, home) = sandbox_home();
        let missing = home.load_config().unwrap();
        std::fs::write(home.config_path(), "").unwrap();
        assert_eq!(home.load_config().unwrap(), missing);
        assert!(
            missing.gates.dir.is_some(),
            "the gate slots are inside the sandbox"
        );
        assert!(
            missing.machine.backup_dir.is_some(),
            "the backups are inside the sandbox"
        );
        assert!(
            !missing.hooks.brief_writable.is_empty(),
            "the notes folder is inside the sandbox"
        );
    }

    #[test]
    fn a_reload_of_a_missing_config_fails_so_a_running_process_keeps_its_own() {
        let (_dir, home) = sandbox_home();
        assert!(
            home.load_config().is_ok(),
            "a first load takes the defaults"
        );
        let error = home.reload_config().unwrap_err().to_string();
        assert!(error.contains("is missing"), "{error}");
        std::fs::write(home.config_path(), "").unwrap();
        assert!(home.reload_config().is_ok());
    }

    #[test]
    fn an_unreadable_config_is_an_error_not_the_defaults() {
        let (_dir, home) = sandbox_home();
        std::fs::create_dir(home.config_path()).unwrap();
        let error = format!("{:#}", home.load_config().unwrap_err());
        assert!(error.contains("reading"), "{error}");
    }

    fn priced(names: &[(&str, &str)]) -> Config {
        let mut text = String::new();
        for (name, input) in names {
            writeln!(text, "[usage.prices.\"{name}\"]\ninput = {input}").unwrap();
        }
        Config::parse(&text, "test").unwrap()
    }

    #[test]
    fn only_a_price_equal_to_its_builtin_row_is_droppable() {
        let builtin = priced(&[("claude-opus-5-5", "4.0"), ("claude-sonnet-5-5", "9.0")]);
        assert_eq!(
            price_droppable(&builtin),
            Vec::<String>::new(),
            "a partial entry differs from the full row"
        );
        let mut config = Config::default();
        config.usage.prices.insert(
            "claude-opus-5-5".to_owned(),
            headwork_core::usage::UsageConfig::builtin_price("claude-opus-5-5")
                .unwrap()
                .clone(),
        );
        config.usage.prices.insert(
            "claude-sonnet-5-5".to_owned(),
            headwork_core::usage::ModelPrices::default(),
        );
        assert_eq!(
            price_droppable(&config),
            vec!["usage.prices.claude-opus-5-5".to_owned()]
        );
    }

    #[test]
    fn a_price_a_shorter_configured_prefix_would_cover_is_kept() {
        let mut config = Config::default();
        let builtin = headwork_core::usage::UsageConfig::builtin_price("claude-opus-5-5")
            .unwrap()
            .clone();
        config.usage.prices.insert(
            "claude-opus".to_owned(),
            headwork_core::usage::ModelPrices::default(),
        );
        config
            .usage
            .prices
            .insert("claude-opus-5-5".to_owned(), builtin);
        assert_eq!(price_droppable(&config), Vec::<String>::new());
    }

    fn folder() -> tempfile::TempDir {
        crate::test_tmp::tempdir()
    }

    fn programs(dir: &Path) -> (PathBuf, PathBuf) {
        let installed = dir.join(crate::ops::install::program_name());
        let other = dir.join(format!("other{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&installed, "a").unwrap();
        std::fs::write(&other, "a").unwrap();
        (installed, other)
    }

    fn home_at(root: &Path, default_root: &Path, installed: &Path, running: &Path) -> Home {
        Home::at(Some(root.to_path_buf()))
            .unwrap()
            .with_whereabouts(
                default_root.to_path_buf(),
                installed.to_path_buf(),
                Some(running.to_path_buf()),
            )
    }

    #[test]
    fn a_program_other_than_the_installed_one_is_refused_the_default_home() {
        let dir = folder();
        let (installed, other) = programs(dir.path());
        let default_root = Path::new("/elsewhere/user/.headwork");
        let home = home_at(default_root, default_root, &installed, &other);
        assert_eq!(home.migrate_policy(), Migrate::Refuse);
        assert!(!home.running_is_installed());
    }

    #[test]
    fn the_installed_program_may_migrate_the_default_home() {
        let dir = folder();
        let (installed, _) = programs(dir.path());
        let default_root = Path::new("/elsewhere/user/.headwork");
        let home = home_at(default_root, default_root, &installed, &installed);
        assert_eq!(home.migrate_policy(), Migrate::Allow);
        assert!(home.running_is_installed());
    }

    #[test]
    fn the_installed_program_is_recognised_through_another_spelling_of_its_path() {
        let dir = folder();
        let (installed, _) = programs(dir.path());
        let spelled = dir.path().join("..").join(dir.path().file_name().unwrap());
        let running = spelled.join(crate::ops::install::program_name());
        let default_root = Path::new("/elsewhere/user/.headwork");
        let home = home_at(default_root, default_root, &installed, &running);
        assert_eq!(home.migrate_policy(), Migrate::Allow);
    }

    #[test]
    fn another_home_is_open_to_every_program() {
        let dir = folder();
        let (installed, other) = programs(dir.path());
        let default_root = Path::new("/elsewhere/user/.headwork");
        let named = home_at(
            Path::new("/elsewhere/work/headwork-home"),
            default_root,
            &installed,
            &other,
        );
        assert_eq!(named.migrate_policy(), Migrate::Allow, "a named home");
        let scratch = home_at(
            &dir.path().join("target").join("tmp").join("h"),
            &dir.path().join("target").join("tmp").join("h"),
            &installed,
            &other,
        );
        assert_eq!(scratch.migrate_policy(), Migrate::Allow, "test scratch");
        let sandbox = Home::at(Some(
            Path::new("/elsewhere/user/.headwork/target/headwork-dev/demo").to_path_buf(),
        ))
        .unwrap();
        assert!(sandbox.is_sandbox(), "the fixture is a sandbox");
        assert_eq!(
            sandbox
                .with_whereabouts(
                    Path::new("/elsewhere/user/.headwork/target/headwork-dev/demo").to_path_buf(),
                    installed,
                    Some(other),
                )
                .migrate_policy(),
            Migrate::Allow,
            "a sandbox"
        );
    }
}
