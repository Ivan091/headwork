//! The headwork home folder: `config.toml`, `state.db`, briefs and the project-local overlays.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_core::config::expand_home;
use headwork_core::config::{HostKind, RetiredHit};
use headwork_core::sandbox::is_sandbox_home;
use headwork_core::vocabulary::RuleMode;
use headwork_core::{Actor, Config, ProjectOverlay, RuleId, TaskName};
use headwork_store::Store;
use sha2::{Digest, Sha256};

/// The environment variable that overrides the home folder.
pub const HOME_VAR: &str = headwork_adapters::runtime::ENV_HOME;

/// The environment variable that names Claude Code's state file instead of the usual place; tests point it at a
/// temporary file.
pub const CLAUDE_JSON_VAR: &str = "HEADWORK_CLAUDE_JSON";

/// The environment variable that names the user's Claude folder (`settings.json`) instead of the usual place; tests
/// point it at a temporary folder.
pub const CLAUDE_DIR_VAR: &str = "HEADWORK_CLAUDE_DIR";

/// The name of a project-local overlay in a project's main checkout.
pub const OVERLAY_FILE: &str = ".headwork.toml";

/// A located home folder.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
    user_dir: PathBuf,
    claude_json: PathBuf,
    claude_dir: PathBuf,
    sandbox: bool,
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
    /// A home whose path, as written or as it resolves, is a sandbox home ([`headwork_core::sandbox`]) is that resolved
    /// path, a sandbox ([`Home::is_sandbox`]), with Claude Code's state file and the user's Claude folder inside it.
    ///
    /// # Errors
    ///
    /// Fails when the user's home folder is unknown, or when `root` is written as a sandbox home but resolves (through a
    /// symbolic link) to a folder that is not one.
    pub fn at(root: Option<PathBuf>) -> Result<Self> {
        let user_dir = std::env::home_dir().context("the user's home folder is unknown")?;
        let root = root.unwrap_or_else(|| {
            std::env::var_os(HOME_VAR).map_or_else(|| user_dir.join(".headwork"), PathBuf::from)
        });
        let (root, sandbox) = sandbox_root(root)?;
        if sandbox {
            refuse_links_inside(&root)?;
            return Ok(Self {
                claude_json: root.join(".claude.json"),
                claude_dir: root.join("claude"),
                root,
                user_dir,
                sandbox,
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
            user_dir,
            claude_json,
            claude_dir,
            sandbox,
        })
    }

    /// Whether this home is a sandbox home: a throwaway store a dev build runs against, where the binary runs only the
    /// commands that stay inside the store, with the fake terminal and git hosts, as the user (`docs/operations.md`,
    /// "Sandbox homes").
    #[must_use]
    pub const fn is_sandbox(&self) -> bool {
        self.sandbox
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

    /// Reads `config.toml` and adds each project's `.headwork.toml` where the main checkout has one.
    ///
    /// # Errors
    ///
    /// Fails when the file is missing or invalid.
    pub fn load_config(&self) -> Result<Config> {
        let path = self.config_path();
        let text = std::fs::read_to_string(&path).with_context(|| {
            format!(
                "no config at {}; write one as in docs/design.md, section 5",
                path.display()
            )
        })?;
        let (config, retired) = Config::parse_reporting(&text, &path.display().to_string())?;
        self.report_retired(&text, &retired);
        let (config, mut droppable) = self.detect_projects(config)?;
        droppable.extend(machine_droppable(&text, &config));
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
            "headwork: config.toml sets keys the repository shows anyway, remove them: {}",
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

    /// Where the repository and machine a synced config comes from are named (`docs/config-sync.md`).
    #[must_use]
    pub fn sources_path(&self) -> PathBuf {
        self.root.join("sources.toml")
    }

    /// The untracked layer of a synced config: secrets and local tweaks.
    #[must_use]
    pub fn local_config_path(&self) -> PathBuf {
        self.root.join("config.local.toml")
    }

    /// The machine layer kept on the machine: employer-internal repository names, paths and hostnames that must not reach
    /// the shared repository. It takes the place of `machines/<machine>/headwork.toml` when it exists.
    #[must_use]
    pub fn machine_config_path(&self) -> PathBuf {
        self.root.join("config.machine.toml")
    }

    /// The effective config before the last sync.
    #[must_use]
    pub fn prev_config_path(&self) -> PathBuf {
        self.root.join("config.toml.prev")
    }

    /// Where each key of the last synced config came from.
    #[must_use]
    pub fn origin_path(&self) -> PathBuf {
        self.root.join("config.origin.json")
    }

    /// Adds each project's `.headwork.toml` where the main checkout has one.
    ///
    /// # Errors
    ///
    /// Fails when an overlay is invalid.
    pub fn with_overlays(&self, config: Config) -> Result<Config> {
        self.detect_projects(config).map(|(config, _)| config)
    }

    /// [`Home::with_overlays`] that also fills the project keys the repository shows and returns the ones the config
    /// sets to the same value, as `project.<name>.<key>`.
    fn detect_projects(&self, mut config: Config) -> Result<(Config, Vec<String>)> {
        let mut droppable = Vec::new();
        for (name, project) in &mut config.projects {
            let main = self.expand(&project.main);
            let overlay = main.join(OVERLAY_FILE);
            if let Some(overlay) = read_overlay(&overlay)? {
                *project = project.clone().with_overlay(overlay);
            }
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

    /// The config of a sandbox home with every folder it writes to moved inside the home: the backlog file, the notes
    /// folder exports write to, the gate slots and the store copies; no push outbox is read. A project whose main
    /// checkout lies outside the home is refused. Any other home's config is left as it is.
    fn confine(&self, mut config: Config) -> Result<Config> {
        if !self.sandbox {
            return Ok(config);
        }
        for (name, project) in &config.projects {
            let main = self.expand(&project.main);
            if !resolved(&main).is_some_and(|main| main.starts_with(&self.root)) {
                bail!(
                    "project `{name}` has its main checkout at {}, outside the sandbox home {}: a sandbox home's projects \
                     live inside it",
                    main.display(),
                    self.root.display()
                );
            }
        }
        let inside = |name: &str| crate::ops::slashed(&self.root.join(name));
        config.backlog.file = Some(inside("backlog.md"));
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

    /// Opens `state.db`, creating the folder and the database when missing.
    ///
    /// # Errors
    ///
    /// Fails when the folder or the database cannot be created or opened.
    pub fn open_store(&self) -> Result<Store> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("creating {}", self.root.display()))?;
        let path = self.store_path();
        Store::open(&path).with_context(|| format!("opening {}", path.display()))
    }
}

/// `root` as the home runs on it, and whether it is a sandbox home: one when the path as written or as it resolves is
/// one, and then the resolved path; a path written as a sandbox home that resolves to one that is not is refused.
fn sandbox_root(root: PathBuf) -> Result<(PathBuf, bool)> {
    let written = root.to_str().is_some_and(is_sandbox_home);
    match resolved(&root) {
        Some(real) if real.to_str().is_some_and(is_sandbox_home) => Ok((real, true)),
        Some(real) if written => bail!(
            "{} is written as a sandbox home but resolves to {}, which is not one: refusing to run over it",
            root.display(),
            real.display()
        ),
        None if written => bail!(
            "{} is written as a sandbox home but cannot be resolved: refusing to run over it",
            root.display()
        ),
        Some(_) | None => Ok((root, false)),
    }
}

/// Refuses a sandbox home that holds a symbolic link, or a file with more than one hard link, anywhere inside it: through
/// either, the store, the backlog file or another file the sandbox writes could be the user's real one (a `state.db`
/// linked to `~/.headwork/state.db` would take backlog writes as the user's). A home not made yet holds nothing.
fn refuse_links_inside(root: &Path) -> Result<()> {
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("reading the sandbox folder {}", folder.display()));
            }
        };
        for entry in entries {
            let path = entry
                .with_context(|| format!("reading the sandbox folder {}", folder.display()))?
                .path();
            let meta = std::fs::symlink_metadata(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            if meta.file_type().is_symlink() {
                bail!(
                    "the sandbox home {} holds the symbolic link {}: a sandbox home holds only its own files, refusing to run \
                     over it",
                    root.display(),
                    path.display()
                );
            }
            if meta.is_dir() {
                folders.push(path);
            } else if hard_links(&meta) > 1 {
                bail!(
                    "the sandbox home {} holds {}, which has another hard link: a sandbox home holds only its own files, \
                     refusing to run over it",
                    root.display(),
                    path.display()
                );
            }
        }
    }
    Ok(())
}

/// The number of hard links of a file.
#[cfg(unix)]
fn hard_links(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    meta.nlink()
}

/// The number of hard links of a file: Windows' count is not readable on stable Rust, so one; a hard link to the real
/// store there stays a gap (`docs/decisions/2026-12-06-sandbox-homes.md`).
#[cfg(not(unix))]
const fn hard_links(_meta: &std::fs::Metadata) -> u64 {
    1
}

/// `path` made absolute with its longest existing part resolved (symbolic links followed) and the rest appended as
/// written; `None` when a part that does not exist yet is `.` or `..`, or the path cannot be made absolute.
fn resolved(path: &Path) -> Option<PathBuf> {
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

/// The machine keys the config sets to what detection finds anyway: `machine.host` when it is the host of this OS and
/// `machine.shell` when it is the shell found without it.
fn machine_droppable(text: &str, config: &Config) -> Vec<String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut droppable = hooks_droppable(&table, config);
    let Some(machine) = table.get("machine").and_then(toml::Value::as_table) else {
        return droppable;
    };
    if machine.contains_key("host") && config.machine.host == HostKind::detected() {
        droppable.push("machine.host".to_owned());
    }
    let normal = |path: &str| path.replace('\\', "/").to_lowercase();
    if let Some(shell) = &config.machine.shell
        && machine.contains_key("shell")
        && normal(shell) == normal(&headwork_adapters::shell::default_shell().to_string_lossy())
    {
        droppable.push("machine.shell".to_owned());
    }
    droppable
}

fn hooks_droppable(table: &toml::Table, config: &Config) -> Vec<String> {
    let Some(hooks) = table.get("hooks").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let mut droppable = Vec::new();
    if hooks.contains_key("enforce") && !config.hooks.enforce {
        droppable.push("hooks.enforce".to_owned());
    }
    if hooks.contains_key("enforce_rules") {
        let (kept, redundant): (Vec<RuleId>, Vec<RuleId>) = config
            .hooks
            .enforce_rules
            .iter()
            .partition(|rule| rule.mode() == RuleMode::Log);
        if kept.is_empty() {
            droppable.push("hooks.enforce_rules".to_owned());
        } else if !redundant.is_empty() {
            let names: Vec<&str> = redundant.iter().map(|rule| rule.as_str()).collect();
            droppable.push(format!("hooks.enforce_rules entries {}", names.join(", ")));
        }
    }
    droppable
}

fn read_overlay(path: &Path) -> Result<Option<ProjectOverlay>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(ProjectOverlay::parse(
            &text,
            &path.display().to_string(),
        )?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}
