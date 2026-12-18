//! `doctor`: checks that the install works and says what to do about what does not (design section 8).
//!
//! Every check is a [`Check`] with a status; only a [`Status::Fail`] makes the command exit non-zero. What the
//! machine offers (programs, the process list, the terminal host, disks) comes in through [`Probe`] and the other
//! arguments of [`Doctor`], so the checks run against fakes in tests.

use headwork_adapters::spawn::Logged;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use headwork_adapters::disk::Disks;
use headwork_adapters::host::TerminalHost;
use headwork_adapters::trust::Trust;
use headwork_adapters::{proc, shell};
use headwork_core::config::{HostKind, RetiredHit};
use headwork_core::vocabulary::RuleMode;
use headwork_core::{Actor, Config, Platform, Role, RuleId};
use headwork_store::{EVENT_WOULD_DENY, EventFilter, MIGRATIONS, Store};
use serde::Serialize;
use serde_json::Value;

mod config_refusals;
mod zellij_checks;

use super::hook_journal;
use super::install::Stamp;
use super::reload::{self, Freshness};
use super::slashed;
use crate::home::Home;

/// The plugin's name in a marketplace entry `headwork@<marketplace>`.
pub const PLUGIN_NAME: &str = "headwork";

/// The events the plugin must hook, as `headwork hook <event>` spells them.
const HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "user-prompt-submit"),
    ("PreToolUse", "pre-tool-use"),
    ("PostToolUse", "post-tool-use"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Fine.
    Ok,
    /// Worth knowing; nothing is broken.
    Warn,
    /// Broken: the install does not work as it should.
    Fail,
}

/// One thing doctor looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// A short stable name.
    pub id: &'static str,
    /// How it came out.
    pub status: Status,
    /// What was found.
    pub detail: String,
    /// What to do about it, when it is not fine.
    pub fix: Option<String>,
}

impl Check {
    fn ok(id: &'static str, detail: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Ok,
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(id: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(id: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            id,
            status: Status::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// Everything doctor found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    /// The checks, in the order they ran.
    pub checks: Vec<Check>,
}

impl DoctorReport {
    /// How many checks have this status.
    #[must_use]
    pub fn count(&self, status: Status) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status == status)
            .count()
    }

    /// Whether no check failed.
    #[must_use]
    pub fn healthy(&self) -> bool {
        self.count(Status::Fail) == 0
    }
}

/// What doctor asks the machine: programs and processes.
pub trait Probe: fmt::Debug {
    /// Runs a program and returns what it printed when it exited successfully.
    fn run(&self, program: &str, args: &[&str]) -> Option<String>;
    /// Where a program is on `PATH`.
    fn which(&self, program: &str) -> Option<PathBuf>;
    /// The ids of the processes running this image.
    fn pids_named(&self, image: &str) -> Option<Vec<u32>>;
}

/// The real machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProbe;

impl Probe for SystemProbe {
    fn run(&self, program: &str, args: &[&str]) -> Option<String> {
        let output = Command::new(program).args(args).output_logged().ok()?;
        output.status.success().then(|| {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            text
        })
    }

    fn which(&self, program: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        let names = [program.to_owned(), format!("{program}.exe")];
        std::env::split_paths(&path)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|candidate| candidate.is_file())
    }

    fn pids_named(&self, image: &str) -> Option<Vec<u32>> {
        proc::pids_named(image).ok()
    }
}

/// Set to `1` by `headwork update` on the `doctor` it runs over the smoke copy of the home.
pub const SMOKE_VAR: &str = "HEADWORK_DOCTOR_SMOKE";

/// How to build the terminal host once the config is known.
pub type HostFactory = fn(&Config) -> Result<Box<dyn TerminalHost>>;

/// What the checks look at.
#[derive(Debug, Clone, Copy)]
pub struct Doctor<'a> {
    /// The headwork home.
    pub home: &'a Home,
    /// This program.
    pub exe: &'a Path,
    /// The Claude config folder, holding `settings.json`.
    pub claude_dir: &'a Path,
    /// Programs and processes.
    pub probe: &'a dyn Probe,
    /// Free disk space.
    pub disks: &'a dyn Disks,
    /// The terminal host.
    pub host: HostFactory,
    /// The operating system, which decides the tick scheduler checked.
    pub platform: Platform,
    /// Whether this run is the smoke test of a downloaded build ([`SMOKE_VAR`]): it may migrate its copy of the store.
    pub smoke: bool,
}

/// Runs every check.
#[must_use]
pub fn doctor(d: &Doctor<'_>) -> DoctorReport {
    let mut checks = vec![binary(d), on_path(d)];
    let config = d.home.load_config();
    match &config {
        Ok(config) => checks.push(Check::ok(
            "config",
            format!(
                "{} projects, host {}, {}",
                config.projects.len(),
                config.machine.host.as_str(),
                "rule modes in code"
            ),
        )),
        Err(error) => checks.push(Check::fail(
            "config",
            format!("{error:#}"),
            "fix the key named above; docs/design.md section 5 lists the keys, `headwork config show` prints those set",
        )),
    }
    checks.push(config_leftover_check(d));
    if config.is_ok() {
        checks.push(deprecated_keys_check(d));
        if let Ok(config) = &config {
            checks.push(flows_check(d, config));
        }
    }
    if let Ok(config) = &config {
        checks.extend(config_refusals::checks(d, config));
    }
    let store = store_check(d, &mut checks);
    if let Ok(config) = &config {
        checks.push(host_check(d, config));
        if config.machine.host == HostKind::Zellij {
            checks.push(zellij_web_check(d, config));
        }
        checks.extend(zellij_checks::checks(d, config, store.as_ref()));
        checks.push(shell_check(config));
        checks.push(rules_folder_check(d, config));
    }
    checks.push(gh_check(d));
    checks.push(claude_check(d));
    checks.extend(plugin_checks(d, config.as_ref().ok()));
    if let Ok(config) = &config {
        checks.push(enforce_check());
        checks.push(plan_folder_check(config));
        checks.push(disk_check(d, config));
        checks.push(update_check(d, config, store.as_ref()));
    }
    if let Ok(config) = &config {
        checks.push(trust_check(d, config, store.as_ref()));
        if let Some(store) = &store {
            checks.push(migrations_check(d, config, store));
            checks.push(usage_prices_check(config, store));
            checks.push(leftovers_check(config, store));
            checks.push(console_check(store));
            checks.push(desk_check(store));
        }
    }
    if let Ok(config) = &config {
        let host_up = checks
            .iter()
            .any(|check| check.id == "host" && check.status == Status::Ok);
        checks.push(notifier_check(config, host_up));
    }
    if let Some(store) = &store {
        checks.extend(store_checks(d, store));
        checks.push(tick_check(store, tick_stale_s(config.as_ref().ok())));
        checks.push(tick_hung_check(d));
        checks.push(tick_loop_check(d, store));
        checks.push(store_backup_check(d, config.as_ref().ok()));
        if d.platform == Platform::MacOs {
            checks.push(tick_agent_check(d.probe, store));
        }
        if d.platform == Platform::Windows {
            checks.push(tick_task_check(d.probe));
        }
    }
    DoctorReport { checks }
}

/// Warns while `~/.headwork` still holds the files of the retired config layer sync.
fn config_leftover_check(d: &Doctor<'_>) -> Check {
    let root = d.home.root();
    let left: Vec<&str> = ["sources.toml", "config.origin.json", "config.toml.prev"]
        .into_iter()
        .filter(|name| root.join(name).exists())
        .collect();
    if left.is_empty() {
        Check::ok("config-leftover", "no file of the retired config sync")
    } else {
        Check::warn(
            "config-leftover",
            format!("{} remain from the retired config sync", left.join(", ")),
            "apply the migration note `retire-config-sync`: `headwork migrate list`",
        )
    }
}

/// Trusts every project's main checkout in Claude Code's state file, so no worker stops at the trust prompt, and
/// logs each change when the store opened.
fn trust_check(d: &Doctor<'_>, config: &Config, store: Option<&Store>) -> Check {
    let found = super::trust::ensure_all(d.home, config);
    let mut granted = Vec::new();
    let mut failed = Vec::new();
    for one in &found {
        if let Some(store) = store {
            drop(super::trust::log(store, d.home, Actor::User, None, one));
        }
        match &one.outcome {
            Ok(Trust::Already) => {}
            Ok(Trust::Granted) => granted.push(one.key.clone()),
            Err(error) => failed.push(format!("{}: {error}", one.project)),
        }
    }
    if !failed.is_empty() {
        return Check::warn(
            "trust",
            failed.join("; "),
            format!(
                "fix {} or trust the folder once by starting `claude` in it; a worker stopped at the prompt is raised as an ask",
                d.home.claude_json().display()
            ),
        );
    }
    let detail = if granted.is_empty() {
        format!("all {} project folders are trusted", found.len())
    } else {
        format!(
            "{} project folders trusted; trusted now: {}",
            found.len(),
            granted.join(", ")
        )
    };
    Check::ok("trust", detail)
}

/// Says whether a console runs (`headwork console`): information only, never a problem.
fn console_check(store: &Store) -> Check {
    session_check(store, Role::Console)
}

/// Says whether a desk runs (`headwork desk`): information only, never a problem.
fn desk_check(store: &Store) -> Check {
    session_check(store, Role::Desk)
}

fn session_check(store: &Store, role: Role) -> Check {
    let name = role.as_str();
    match store.live_sessions_of(role) {
        Ok(rows) => {
            let alive: Vec<String> = rows
                .iter()
                .filter(|row| super::console::launcher_alive(row))
                .map(|row| {
                    format!(
                        "{} (session {}{})",
                        row.rc_name,
                        row.id,
                        row.host_surface.as_deref().map_or_else(
                            || ", in a terminal".to_owned(),
                            |surface| format!(", surface {surface}")
                        )
                    )
                })
                .collect();
            if alive.is_empty() {
                Check::ok(
                    name,
                    format!("no {name} runs; open one with `headwork {name}`"),
                )
            } else {
                Check::ok(name, format!("{} run: {}", alive.len(), alive.join("; ")))
            }
        }
        Err(error) => Check::warn(name, format!("{error}"), "check the store"),
    }
}

fn leftovers_check(config: &Config, store: &Store) -> Check {
    match super::leftovers::list(store, config, false) {
        Ok(found) if found.is_empty() => Check::ok(
            "rc-leftovers",
            "no ended session left a Remote Control entry in the Claude app",
        ),
        Ok(found) => {
            let names: Vec<&str> = found
                .iter()
                .take(5)
                .map(|leftover| leftover.rc_name.as_str())
                .collect();
            let more = found.len().saturating_sub(names.len());
            let rest = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            Check::warn(
                "rc-leftovers",
                format!(
                    "{} ended sessions may still be listed in the Claude app: {}{rest}",
                    found.len(),
                    names.join(", "),
                ),
                "archive them in the Claude app, then run `headwork leftovers clear --all`",
            )
        }
        Err(error) => Check::warn("rc-leftovers", format!("{error}"), "check the store"),
    }
}

/// Every review flow, built-in and the home's, validated as `headwork flow check` does; a broken one fails while
/// reviews are on and warns while they are off.
fn flows_check(d: &Doctor<'_>, config: &Config) -> Check {
    let reports = super::flows::check_all(d.home.root(), &config.models.allowed);
    let broken: Vec<String> = reports
        .iter()
        .filter(|report| !report.ok())
        .map(|report| format!("{} ({})", report.name, report.problems.join("; ")))
        .collect();
    if broken.is_empty() {
        let names: Vec<&str> = reports.iter().map(|report| report.name.as_str()).collect();
        return Check::ok(
            "flows",
            format!("{} flow(s) valid: {}", names.len(), names.join(", ")),
        );
    }
    let detail = format!("broken flows: {}", broken.join(", "));
    let from_home = reports
        .iter()
        .any(|report| !report.ok() && matches!(report.origin, super::flows::Origin::Home(_)));
    let from_builtin = reports
        .iter()
        .any(|report| !report.ok() && report.origin == super::flows::Origin::Builtin);
    let fix = match (from_home, from_builtin) {
        (true, true) => {
            "fix or remove the files under <home>/flows and update headwork; `headwork flow check` shows each problem"
        }
        (true, false) => {
            "fix or remove the file under <home>/flows; `headwork flow check` shows each problem"
        }
        (false, _) => {
            "a built-in flow is broken: run `headwork update`; `headwork flow check` shows each problem"
        }
    };
    Check::fail("flows", detail, fix)
}

fn rules_folder_check(d: &Doctor<'_>, config: &Config) -> Check {
    let files = match super::rules::RuleFiles::load(d.home, config) {
        Ok(files) => files,
        Err(error) => {
            return Check::fail(
                "rules-folder",
                format!("{error:#}"),
                "fix the unreadable rules file",
            );
        }
    };
    let problems = files.folder_problems();
    let overrides = files.overrides();
    let orphans = files.orphans();
    if !orphans.is_empty() {
        return Check::warn(
            "rules-folder",
            format!(
                "{} holds files headwork does not inject: {}",
                files.dir().display(),
                orphans.join(", ")
            ),
            "they are not injected into any session; move what you still need into a project's CLAUDE.md, then delete the file",
        );
    }
    if !overrides.is_empty() {
        return Check::warn(
            "rules-folder",
            format!(
                "{} overrides the built-in rules: {}",
                files.dir().display(),
                overrides.join(", ")
            ),
            "delete an override you no longer need; the next hook call writes the built-in copy",
        );
    }
    if problems.is_empty() {
        return Check::ok(
            "rules-folder",
            format!(
                "{} holds the rules the hook points to",
                files.dir().display()
            ),
        );
    }
    Check::warn(
        "rules-folder",
        format!(
            "{} lacks or has stale: {}",
            files.dir().display(),
            problems.join(", ")
        ),
        "the next hook call writes them; or run `headwork board`",
    )
}

fn plan_folder_check(config: &Config) -> Check {
    if config.hooks.brief_writable.is_empty() {
        Check::warn(
            "plan-folder",
            "`[hooks] brief_writable` names no folder: an analysis or an epic's plan has nowhere to be written, \
             so Re-analyze and `backlog analyze` are refused",
            "set `brief_writable` under `[hooks]` in `~/.headwork/config.toml`, then run `headwork config check`",
        )
    } else {
        Check::ok(
            "plan-folder",
            "analyses and plans have a folder to be written in",
        )
    }
}

fn deprecated_keys_check(d: &Doctor<'_>) -> Check {
    let text = std::fs::read_to_string(d.home.config_path()).unwrap_or_default();
    let retired = Config::retired_keys(&text);
    if retired.is_empty() {
        return Check::ok("config-keys", "no retired keys");
    }
    let list: Vec<String> = retired.iter().map(RetiredHit::describe).collect();
    Check::warn(
        "config-keys",
        format!("retired keys, still accepted: {}", list.join(", ")),
        "rename or remove them in config.toml",
    )
}

fn binary(d: &Doctor<'_>) -> Check {
    let version = crate::version::text();
    if d.exe.is_file() {
        Check::ok(
            "binary",
            format!("headwork {version} at {}", slashed(d.exe)),
        )
    } else {
        Check::fail(
            "binary",
            format!("the running program {} is gone", slashed(d.exe)),
            "rebuild it with `cargo build --release -p headwork` and run that one",
        )
    }
}

fn on_path(d: &Doctor<'_>) -> Check {
    d.probe.which("headwork").map_or_else(
        || {
            Check::warn(
                "path",
                "`headwork` is not on PATH; sessions started by headwork use HEADWORK_EXE and are not affected",
                format!(
                    "copy {} to a folder on PATH, such as ~/.local/bin/headwork{}",
                    slashed(d.exe),
                    std::env::consts::EXE_SUFFIX
                ),
            )
        },
        |found| {
            Check::ok(
                "path",
                format!("`headwork` resolves to {}", slashed(&found)),
            )
        },
    )
}

fn store_check(d: &Doctor<'_>, checks: &mut Vec<Check>) -> Option<Store> {
    let path = d.home.root().join("state.db");
    if !path.exists() {
        checks.push(Check::warn(
            "store",
            format!("{} does not exist yet", slashed(&path)),
            "any command that reads the store, such as `headwork board`, creates it",
        ));
        return None;
    }
    let latest = i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX);
    let mut schema = Store::schema_of(&path);
    let mut migration_error = None;
    let behind = matches!(schema, Ok(found) if found < latest);
    if behind && d.smoke && d.home.migrate_policy() == headwork_store::Migrate::Allow {
        migration_error = d.home.open_store().err();
        schema = Store::schema_of(&path);
    }
    match schema {
        Ok(found) if found == latest => match d.home.open_store() {
            Ok(store) => {
                checks.push(Check::ok(
                    "store",
                    format!("{} at schema {found}", slashed(&path)),
                ));
                Some(store)
            }
            Err(error) => {
                checks.push(Check::fail(
                    "store",
                    format!("{error:#}"),
                    "restore state.db from a copy, or move it away to start a new store",
                ));
                None
            }
        },
        Ok(found) => {
            let detail = migration_error.map_or_else(
                || format!("schema {found}, this build knows {latest}; doctor does not migrate it"),
                |error| {
                    format!(
                        "schema {found}, this build knows {latest}; migrating it failed: {error:#}"
                    )
                },
            );
            checks.push(Check::fail("store", detail, behind_fix(d.home)));
            None
        }
        Err(error @ headwork_store::StoreError::SchemaTooNew { .. }) => {
            checks.push(Check::fail(
                "store",
                format!("{error}"),
                format!(
                    "the store is ahead of this build: use a headwork at least as new as the one that wrote it, such as the \
                     installed {}, or `headwork update`",
                    slashed(d.home.installed_program())
                ),
            ));
            None
        }
        Err(error) => {
            checks.push(Check::fail(
                "store",
                format!("{error}"),
                "restore state.db from a copy, or move it away to start a new store",
            ));
            None
        }
    }
}

/// How a store behind this build gets migrated: by any build over a home this one may migrate, else by the installed one.
fn behind_fix(home: &Home) -> String {
    if home.migrate_policy() == headwork_store::Migrate::Allow {
        "run any headwork command, such as `headwork board`, to migrate it".to_owned()
    } else {
        format!(
            "the installed {} migrates it: run any command with it, or install this build with `headwork install`",
            slashed(home.installed_program())
        )
    }
}

const SHELL_FIX: &str =
    "set `shell = \"C:/Program Files/Git/bin/bash.exe\"` under [machine] in config.toml";

fn shell_check(config: &Config) -> Check {
    let configured = config.machine.shell.as_deref();
    let shell = shell::resolve(configured);
    let shown = slashed(&shell);
    let source = if configured.is_some() {
        "configured"
    } else {
        "default"
    };
    if shell::is_wsl_bash(&shell) {
        return Check::fail(
            "shell",
            format!(
                "the {source} shell {shown} is WSL's bash: its git has no SSH keys, so worktree scripts hang"
            ),
            SHELL_FIX,
        );
    }
    if cfg!(windows) && shell::is_bare(&shell) {
        return Check::warn(
            "shell",
            format!(
                "the {source} shell is a bare `{shown}`, which Windows may resolve to WSL's System32/bash.exe"
            ),
            SHELL_FIX,
        );
    }
    if !shell::is_bare(&shell) && !shell.is_file() {
        return Check::fail(
            "shell",
            format!("the {source} shell {shown} does not exist"),
            SHELL_FIX,
        );
    }
    Check::ok("shell", format!("{source} shell {shown}"))
}

fn host_check(d: &Doctor<'_>, config: &Config) -> Check {
    let reply = (d.host)(config).and_then(|host| host.ping().map_err(anyhow::Error::from));
    match reply {
        Ok(()) => Check::ok("host", format!("{} answers", config.machine.host.as_str())),
        Err(error) => Check::fail(
            "host",
            format!(
                "{} does not answer: {error:#}",
                config.machine.host.as_str()
            ),
            format!(
                "start {}, or set `machine.host_bin` in config.toml to its CLI",
                config.machine.host.as_str()
            ),
        ),
    }
}

/// What `zellij web --status` says: the address it checked and whether a server answered there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WebStatus {
    online: bool,
    address: Option<String>,
}

impl WebStatus {
    fn parse(text: &str) -> Self {
        Self {
            online: text.contains("Web server online"),
            address: text
                .split_once("http://")
                .map(|(_, rest)| {
                    rest.split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches('.')
                        .to_owned()
                })
                .filter(|address| !address.is_empty()),
        }
    }

    fn on_localhost(&self) -> bool {
        self.address.as_deref().is_none_or(|address| {
            let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
            matches!(
                host.trim_matches(['[', ']']),
                "127.0.0.1" | "localhost" | "::1"
            )
        })
    }
}

/// The phone view serves Zellij sessions through `zellij web`; it is optional, so a server that is down is only a note.
fn zellij_web_check(d: &Doctor<'_>, config: &Config) -> Check {
    let program = config.machine.host_bin.as_deref().unwrap_or("zellij");
    let Some(text) = d.probe.run(program, &["web", "--status"]) else {
        return Check::ok(
            "zellij-web",
            "`zellij web --status` did not answer; the phone view is not set up",
        );
    };
    let status = WebStatus::parse(&text);
    let address = status.address.as_deref().unwrap_or("an unknown address");
    if !status.online {
        return Check::ok(
            "zellij-web",
            format!(
                "not running (checked {address}); the phone view needs `zellij web --start -d`"
            ),
        );
    }
    if status.on_localhost() {
        Check::ok(
            "zellij-web",
            format!("listening on {address}, localhost only"),
        )
    } else {
        Check::warn(
            "zellij-web",
            format!("listening on {address}, not localhost"),
            "bind it to 127.0.0.1 (`web_server_ip` in the Zellij config.kdl) and publish it with `tailscale serve`; \
             see docs/zellij.md, \"Phone\"",
        )
    }
}

fn gh_check(d: &Doctor<'_>) -> Check {
    d.probe.run("gh", &["auth", "status"]).map_or_else(
        || {
            Check::fail(
                "gh",
                "`gh auth status` failed: gh is missing or logged out",
                "run `gh auth login`; pull request state in the tick needs it",
            )
        },
        |text| {
            Check::ok(
                "gh",
                text.lines()
                    .find(|line| line.contains("Logged in"))
                    .map_or("logged in", str::trim)
                    .to_owned(),
            )
        },
    )
}

fn claude_check(d: &Doctor<'_>) -> Check {
    d.probe.run("claude", &["--version"]).map_or_else(
        || {
            Check::fail(
                "claude",
                "`claude --version` failed",
                "install Claude Code and put it on PATH",
            )
        },
        |text| Check::ok("claude", text.trim().to_owned()),
    )
}

/// What `settings.json` says about the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Installed {
    marketplace: String,
    enabled: bool,
    root: Option<PathBuf>,
}

fn installed_plugin(settings: &Value) -> Option<Installed> {
    let enabled = settings.get("enabledPlugins")?.as_object()?;
    let prefix = format!("{PLUGIN_NAME}@");
    let (key, value) = enabled.iter().find(|(key, _)| key.starts_with(&prefix))?;
    let marketplace = key.strip_prefix(&prefix)?.to_owned();
    let root = settings
        .get("extraKnownMarketplaces")
        .and_then(|known| known.get(&marketplace))
        .and_then(|entry| entry.get("source"))
        .and_then(|source| source.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from);
    Some(Installed {
        marketplace,
        enabled: value.as_bool().unwrap_or(false),
        root,
    })
}

const INSTALL_FIX: &str = concat!(
    "add `\"extraKnownMarketplaces\": {\"headwork\": {\"source\": {\"source\": \"directory\", \"path\": \"<repo>\"}}}` ",
    "and `\"enabledPlugins\": {\"headwork@headwork\": true}` to ~/.claude/settings.json, ",
    "or set `hooks.plugin_dir` in config.toml"
);

fn user_settings(claude_dir: &Path) -> Option<Value> {
    std::fs::read_to_string(claude_dir.join("settings.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
}

/// Whether the user's `settings.json` in `claude_dir` enables the plugin, so every session loads it and its
/// `SessionStart` hook injects the rules.
#[must_use]
pub fn plugin_enabled_in(claude_dir: &Path) -> bool {
    user_settings(claude_dir)
        .as_ref()
        .and_then(installed_plugin)
        .is_some_and(|installed| installed.enabled)
}

fn plugin_checks(d: &Doctor<'_>, config: Option<&Config>) -> Vec<Check> {
    let settings = user_settings(d.claude_dir);
    let installed = settings.as_ref().and_then(installed_plugin);
    let launcher_dir = config
        .and_then(|config| config.hooks.plugin_dir.as_deref())
        .map(|dir| d.home.expand(dir));
    let mut checks = Vec::new();
    let plugin_dir = match (&installed, &launcher_dir) {
        (Some(installed), launcher) if installed.enabled => {
            let Some(root) = &installed.root else {
                checks.push(Check::fail(
                    "plugin",
                    format!(
                        "enabled as {PLUGIN_NAME}@{} but the marketplace has no directory source in settings.json",
                        installed.marketplace
                    ),
                    INSTALL_FIX,
                ));
                return checks;
            };
            let plugin = root.join("plugin");
            let manifest = plugin.join(".claude-plugin/plugin.json").is_file();
            let market = root.join(".claude-plugin/marketplace.json").is_file();
            if manifest && market {
                checks.push(Check::ok(
                    "plugin",
                    format!(
                        "enabled as {PLUGIN_NAME}@{} from {}",
                        installed.marketplace,
                        slashed(root)
                    ),
                ));
            } else {
                checks.push(Check::fail(
                    "plugin",
                    format!(
                        "{} lacks plugin/.claude-plugin/plugin.json or .claude-plugin/marketplace.json",
                        slashed(root)
                    ),
                    "check out a headwork revision that has them (milestone 7 or later)",
                ));
            }
            if launcher.is_some() {
                checks.push(Check::warn(
                    "plugin-twice",
                    "the plugin is installed in settings.json and also named by hooks.plugin_dir: hooks would run twice",
                    "remove `plugin_dir` from [hooks] in config.toml",
                ));
            }
            Some(plugin)
        }
        (_, Some(dir)) => {
            checks.push(Check::ok(
                "plugin",
                format!(
                    "loaded by the launcher from {} (managed sessions only)",
                    slashed(dir)
                ),
            ));
            Some(dir.clone())
        }
        (Some(_), None) => {
            checks.push(Check::fail(
                "plugin",
                "settings.json lists the plugin but disabled",
                "set `\"headwork@headwork\": true` in enabledPlugins",
            ));
            None
        }
        (None, None) => {
            checks.push(Check::fail(
                "plugin",
                "no session loads the plugin: it is not in settings.json and hooks.plugin_dir is unset",
                INSTALL_FIX,
            ));
            None
        }
    };
    if let Some(plugin) = plugin_dir {
        checks.push(hooks_check(&plugin));
    }
    if installed.is_some_and(|installed| installed.enabled) {
        checks.push(loaded_check(d));
    }
    checks
}

fn hooks_check(plugin: &Path) -> Check {
    let path = plugin.join("hooks/hooks.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Check::fail(
            "hooks",
            format!("{} is missing", slashed(&path)),
            "check out a headwork revision that has plugin/hooks/hooks.json",
        );
    };
    let Ok(json) = serde_json::from_str::<Value>(&text) else {
        return Check::fail(
            "hooks",
            format!("{} is not valid JSON", slashed(&path)),
            "restore it from git",
        );
    };
    let missing: Vec<&str> = HOOK_EVENTS
        .iter()
        .filter(|(claude, word)| {
            !json["hooks"][claude]
                .to_string()
                .contains(&format!("hook {word}"))
        })
        .map(|(claude, _)| *claude)
        .collect();
    if missing.is_empty() {
        Check::ok(
            "hooks",
            format!("{} events call `headwork hook`", HOOK_EVENTS.len()),
        )
    } else {
        Check::fail(
            "hooks",
            format!("no `headwork hook` command for {}", missing.join(", ")),
            "restore plugin/hooks/hooks.json from git",
        )
    }
}

fn loaded_check(d: &Doctor<'_>) -> Check {
    match d.probe.run("claude", &["plugin", "list"]) {
        Some(text) if text.contains(PLUGIN_NAME) => {
            Check::ok("plugin-loaded", "`claude plugin list` shows headwork")
        }
        Some(_) => Check::warn(
            "plugin-loaded",
            "`claude plugin list` does not show headwork",
            "start a new session; if it still does not show, check the marketplace path in settings.json",
        ),
        None => Check::warn(
            "plugin-loaded",
            "`claude plugin list` did not run",
            "update Claude Code",
        ),
    }
}

fn enforce_check() -> Check {
    let enforced = RuleId::ALL
        .iter()
        .filter(|rule| rule.mode() == RuleMode::Enforce)
        .count();
    Check::ok(
        "enforce",
        format!(
            "{enforced} rules block the call by their mode in code, the rest only log would-deny events (`headwork shadow-report`)"
        ),
    )
}

fn disk_check(d: &Doctor<'_>, config: &Config) -> Check {
    let mut probe = d.home.root();
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent,
            None => break,
        }
    }
    match d.disks.free_bytes(probe) {
        Ok(bytes) => {
            let gb = bytes / (1024 * 1024 * 1024);
            let stop = u64::from(config.watch.disk_stop_gb);
            let warn = u64::from(config.watch.disk_warn_gb);
            let text = format!("{gb} GB free on the volume of {}", slashed(probe));
            if gb < stop {
                Check::fail(
                    "disk",
                    text,
                    format!(
                        "free space below disk_stop_gb = {stop}: the queue stays paused; delete renders or caches"
                    ),
                )
            } else if gb < warn {
                Check::warn(
                    "disk",
                    text,
                    format!(
                        "free space below disk_warn_gb = {warn}; delete renders or caches soon"
                    ),
                )
            } else {
                Check::ok("disk", text)
            }
        }
        Err(error) => Check::warn(
            "disk",
            format!("cannot read free space of {}: {error}", slashed(probe)),
            "check the volume",
        ),
    }
}

/// How far back `usage-prices` looks for models that spent tokens.
const USAGE_PRICES_WINDOW_S: u64 = 7 * 86_400;

/// A warning for models that spent tokens in the last 7 days and have no price, built in or in `[usage.prices]`, so their
/// estimates show `?` (`docs/usage.md`, section 6).
fn usage_prices_check(config: &Config, store: &Store) -> Check {
    let models = store.instant_ago(USAGE_PRICES_WINDOW_S).and_then(|since| {
        store.usage_totals(&headwork_store::UsageQuery {
            by: headwork_core::UsageGroup::Model,
            since: Some(since),
            tasks: None,
            unmanaged: true,
        })
    });
    match models {
        Ok(models) => {
            let unpriced: Vec<String> = models
                .into_iter()
                .filter(|row| row.tokens.total() > 0 && config.usage.price_for(&row.key).is_none())
                .map(|row| row.key)
                .collect();
            if unpriced.is_empty() {
                Check::ok("usage-prices", "every model of the last 7 days has a price")
            } else {
                Check::warn(
                    "usage-prices",
                    format!(
                        "no price for models seen in the last 7 days: {}",
                        unpriced.join(", ")
                    ),
                    "add `[usage.prices.\"<model or prefix>\"]` with the API list prices to config.toml; their estimates show ?",
                )
            }
        }
        Err(error) => Check::warn("usage-prices", format!("{error}"), "check the store"),
    }
}

fn update_check(d: &Doctor<'_>, config: &Config, store: Option<&Store>) -> Check {
    let (failing, detail) = super::update::doctor_summary(
        d.home,
        config,
        tick_is_running(store, tick_stale_s(Some(config))),
    );
    if failing {
        Check::warn(
            "update",
            detail,
            "the installed build runs on; a latched release is tried again only when a newer one is published, or by \
             `headwork update --to <tag>`; `headwork log` shows the update-failed events",
        )
    } else {
        Check::ok("update", detail)
    }
}

/// A warning when a migration note of a configured repository waits for this machine; reads the refs fetched before,
/// so `doctor` stays fast.
fn migrations_check(d: &Doctor<'_>, config: &Config, store: &Store) -> Check {
    match super::migrate::pending(store, d.home, config, false) {
        Ok(pending) if pending.is_empty() => {
            Check::ok("migrations-pending", "no migration note waits")
        }
        Ok(pending) => Check::warn(
            "migrations-pending",
            format!(
                "{} migration note(s) pending: {}",
                pending.len(),
                pending.join(", ")
            ),
            "run `headwork migrate list`, then `headwork migrate apply <note>`",
        ),
        Err(error) => Check::warn(
            "migrations-pending",
            format!("{error:#}"),
            "check the store and the configured checkouts",
        ),
    }
}

/// The tick's host notifications are how the user hears of failures: the host must answer.
fn notifier_check(config: &Config, host_up: bool) -> Check {
    if host_up && config.machine.host == HostKind::Zellij {
        Check::ok(
            "notifier",
            "the tick's notices reach only a client attached to a Zellij session; there is no phone push",
        )
    } else if host_up {
        Check::ok(
            "notifier",
            format!("the tick notifies through {}", config.machine.host.as_str()),
        )
    } else {
        Check::fail(
            "notifier",
            format!(
                "{} does not answer, so no notification reaches you",
                config.machine.host.as_str()
            ),
            "start the terminal host (see the `host` check)",
        )
    }
}

fn store_checks(d: &Doctor<'_>, store: &Store) -> Vec<Check> {
    vec![
        orphans(d, store),
        builds(store),
        shadow_count(store),
        hook_failures_check(d, store),
    ]
}

/// The tick interval assumed when the config cannot be read.
const DEFAULT_TICK_EVERY_S: u64 = 300;

/// How old the last tick may be before it counts as not running: the loop's interval plus the longest a run may hold
/// `tick.lock` before it is called hung.
fn tick_stale_s(config: Option<&Config>) -> u64 {
    config.map_or(DEFAULT_TICK_EVERY_S, |config| {
        u64::from(config.tick.every_s)
    }) + headwork_core::watch::TICK_HUNG_AFTER_S
}

/// Whether a tick ran recently enough to count as scheduled: the one signal that holds on every platform.
fn tick_is_running(store: Option<&Store>, stale_s: u64) -> bool {
    store
        .and_then(|store| store.last_tick_age_s().ok().flatten())
        .is_some_and(|age| age <= stale_s)
}

/// A warning when a tick has held `tick.lock` for so long that every later run exits without acting.
fn tick_hung_check(d: &Doctor<'_>) -> Check {
    match super::tick_lock::hung(d.home.root(), super::tick_lock::now_s()) {
        Ok(Some(stamp)) => Check::warn(
            "tick-hung",
            format!(
                "the tick of process {} has held tick.lock since {} min ago; later runs exit without acting",
                stamp.pid,
                super::tick_lock::now_s().saturating_sub(stamp.started_s) / 60
            ),
            format!(
                "look at what process {} waits on (a hung gh or wmux call); end it and the next tick takes the lock",
                stamp.pid
            ),
        ),
        Ok(None) => Check::ok("tick-hung", "no tick holds tick.lock for long"),
        Err(error) => Check::warn("tick-hung", format!("{error:#}"), "check the home folder"),
    }
}

/// A warning when the newest daily copy of the store is older than two days; none yet is fine, the
/// tick check covers a tick that never ran.
fn store_backup_check(d: &Doctor<'_>, config: Option<&Config>) -> Check {
    use super::store_backup::{STALE_AFTER_S, dir, folder, newest_age_s, now_ms};
    let backups = config.map_or_else(|| dir(d.home.root()), |config| folder(d.home, config));
    match newest_age_s(&backups, now_ms()) {
        Some(age) if age <= STALE_AFTER_S => Check::ok(
            "store-backup",
            format!("the newest daily copy of the store is {} h old", age / 3600),
        ),
        Some(age) => Check::warn(
            "store-backup",
            format!("the newest daily copy of the store is {} h old", age / 3600),
            "the tick makes one a day: check that it runs and `headwork log` for `store-backup-failed`",
        ),
        None => Check::ok(
            "store-backup",
            "no daily copy of the store yet; the next tick makes one",
        ),
    }
}

fn tick_check(store: &Store, stale_s: u64) -> Check {
    let age = match store.last_tick_age_s() {
        Ok(age) => age,
        Err(error) => return Check::warn("tick", format!("{error}"), "check the store"),
    };
    let when = age.map_or_else(
        || "no tick has run".to_owned(),
        |age| format!("the last tick ran {} min ago", age / 60),
    );
    match age {
        Some(age) if age <= stale_s => Check::ok("tick", when),
        _ => Check::warn(
            "tick",
            format!("{when}: nothing moves merged tasks, interrupted sessions or the queue"),
            "run `headwork tick --install` (docs/operations.md, Scheduling the tick)",
        ),
    }
}

const TICK_INSTALL_FIX: &str = "run `headwork tick --install` after the user's `Allow` tap (docs/operations.md, Scheduling the tick)";

/// Whether the launch agent that runs the tick on macOS is loaded, and whether it runs the loop rather than an old
/// single run every few minutes.
fn tick_agent_check(probe: &dyn Probe, store: &Store) -> Check {
    let label = super::launchd::LABEL;
    let when = match store.last_tick_age_s() {
        Ok(Some(age)) => format!("the last tick ran {} min ago", age / 60),
        Ok(None) => "no tick has run".to_owned(),
        Err(error) => format!("the last tick is unknown: {error}"),
    };
    let Some(uid) = probe
        .run("id", &["-u"])
        .map(|text| text.trim().to_owned())
        .filter(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()))
    else {
        return Check::warn(
            "tick-agent",
            format!("`id -u` gave no user id; {when}"),
            "check the account",
        );
    };
    let service = format!("gui/{uid}/{label}");
    if let Some(printed) = probe.run("launchctl", &["print", &service]) {
        if agent_is_outdated(&printed) {
            return Check::warn(
                "tick-agent",
                format!(
                    "{service} still runs the tick as a single run every few minutes, not `tick --loop`; {when}"
                ),
                TICK_INSTALL_FIX,
            );
        }
        return Check::ok(
            "tick-agent",
            format!("{service} is loaded and runs `tick --loop`; {when}"),
        );
    }
    let detail = format!("{service} is not loaded; {when}");
    Check::warn("tick-agent", detail, TICK_INSTALL_FIX)
}

/// Whether what `launchctl print` shows is the old agent: an interval and no `--loop`.
fn agent_is_outdated(printed: &str) -> bool {
    printed.contains("run interval")
        || (printed.contains("arguments") && !printed.contains("--loop"))
}

/// The text of the first `<tag>…</tag>` in `xml`, in any letter case.
fn xml_value(xml: &str, tag: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{}>", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let (_, after_open) = lower.split_once(&open)?;
    let (value, _) = after_open.split_once(&close)?;
    Some(value.trim().to_owned())
}

/// What is wrong with the task definition `xml` for the loop: each, in a few words.
fn task_problems(xml: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let lower = xml.to_ascii_lowercase();
    if !lower.contains("<arguments>tick --loop") {
        problems.push("it runs a single tick, not `tick --loop`".to_owned());
    }
    if !lower.contains(&super::windowless::launcher_name().to_ascii_lowercase()) {
        problems
            .push("it runs headwork directly, so a console window flashes at every run".to_owned());
    }
    match xml_value(xml, "ExecutionTimeLimit") {
        Some(limit) if limit.eq_ignore_ascii_case("PT0S") => {}
        Some(limit) => problems.push(format!(
            "it has a time limit of {limit}, which ends the loop"
        )),
        None => problems.push("it has the default time limit of three days".to_owned()),
    }
    if xml_value(xml, "StopIfGoingOnBatteries")
        .is_none_or(|value| !value.eq_ignore_ascii_case("false"))
    {
        problems.push("it stops on battery".to_owned());
    }
    if xml_value(xml, "DisallowStartIfOnBatteries")
        .is_none_or(|value| !value.eq_ignore_ascii_case("false"))
    {
        problems.push("it does not start on battery".to_owned());
    }
    if !lower.contains("<logontrigger>") {
        problems.push("it has no logon trigger".to_owned());
    }
    problems
}

/// Whether the scheduled task that runs the tick on Windows exists and runs the windowless launcher with
/// `tick --loop`, with no time limit and no stop on battery.
fn tick_task_check(probe: &dyn Probe) -> Check {
    let task = super::schedule::TASK_NAME;
    let Some(xml) = probe.run("schtasks", &["/Query", "/TN", task, "/XML"]) else {
        let detail = format!("the scheduled task \"{task}\" is not there");
        return Check::warn("tick-task", detail, TICK_INSTALL_FIX);
    };
    let problems = task_problems(&xml);
    if problems.is_empty() {
        let launcher = super::windowless::launcher_name();
        Check::ok(
            "tick-task",
            format!("\"{task}\" runs the windowless {launcher} with `tick --loop`"),
        )
    } else {
        Check::warn(
            "tick-task",
            format!("\"{task}\" is outdated: {}", problems.join("; ")),
            TICK_INSTALL_FIX,
        )
    }
}

/// Whether a loop holds `tick-loop.lock`, and when a tick last ran.
fn tick_loop_check(d: &Doctor<'_>, store: &Store) -> Check {
    let when = match store.last_tick_age_s() {
        Ok(Some(age)) => format!("the last tick ran {} min ago", age / 60),
        Ok(None) => "no tick has run".to_owned(),
        Err(error) => format!("the last tick is unknown: {error}"),
    };
    match super::tick_loop::acquire(d.home.root()) {
        Ok(None) => Check::ok("tick-loop", format!("a loop holds tick-loop.lock; {when}")),
        Ok(Some(_free)) => Check::warn(
            "tick-loop",
            format!("no loop holds tick-loop.lock; {when}"),
            "the scheduler starts one at logon and every few minutes if it is gone; if none comes, run `headwork tick --install`",
        ),
        Err(error) => Check::warn("tick-loop", format!("{error:#}"), "check the home folder"),
    }
}

fn builds(store: &Store) -> Check {
    match store.live_sessions_with_event(reload::EVENT_BUILD) {
        Ok(live) => {
            let sessions = reload::classify(&live, |exe| Stamp::of(exe).ok());
            let detail = reload::summary(&sessions);
            if reload::named(&sessions, Freshness::Pinned).is_empty() {
                Check::ok("builds", detail)
            } else {
                Check::warn("builds", detail, reload::PINNED_FIX)
            }
        }
        Err(error) => Check::warn("builds", format!("{error}"), "check the store"),
    }
}

const fn claude_image() -> &'static str {
    if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    }
}

fn orphans(d: &Doctor<'_>, store: &Store) -> Check {
    let Some(running) = d.probe.pids_named(claude_image()) else {
        return Check::warn(
            "processes",
            "the process list could not be read",
            "check that `tasklist` (Windows) or `pgrep` runs",
        );
    };
    let tracked: Vec<u32> = store
        .live_session_pids()
        .unwrap_or_default()
        .into_iter()
        .flat_map(|(_, claude, launcher)| [claude, launcher])
        .flatten()
        .collect();
    let untracked: Vec<String> = running
        .iter()
        .filter(|pid| !tracked.contains(pid))
        .map(ToString::to_string)
        .collect();
    Check::ok(
        "processes",
        format!(
            "{} {} processes, {} tracked by the store; untracked (unmanaged sessions or leftovers; Windows gives no parent ids \
             without PowerShell, so none can be called an orphan): {}",
            running.len(),
            claude_image(),
            running.len() - untracked.len(),
            if untracked.is_empty() {
                "none".to_owned()
            } else {
                untracked.join(", ")
            }
        ),
    )
}

fn shadow_count(store: &Store) -> Check {
    match store.events(EventFilter {
        task: None,
        limit: u32::MAX,
    }) {
        Ok(events) => {
            let count = events
                .iter()
                .filter(|event| event.kind == EVENT_WOULD_DENY)
                .count();
            Check::ok(
                "shadow",
                format!(
                    "{count} would-deny events in the log of {} events; `headwork shadow-report` lists them by rule",
                    events.len()
                ),
            )
        }
        Err(error) => Check::warn("shadow", format!("{error}"), "check the store"),
    }
}

const HOUR_S: u64 = 3600;
const DAY_S: u64 = 24 * HOUR_S;

/// Fails on a `hook-failed` event in the last hour, warns on one in the last 24 hours; the detail is the 7-day table of
/// failures and slow calls by build version, and the journal lines still waiting for the tick.
fn hook_failures_check(d: &Doctor<'_>, store: &Store) -> Check {
    let week = 7 * DAY_S;
    let read = |kind| store.events_of_kind_within(kind, week);
    let (failed, slow) = match (
        read(hook_journal::EVENT_HOOK_FAILED),
        read(hook_journal::EVENT_HOOK_SLOW),
    ) {
        (Ok(failed), Ok(slow)) => (failed, slow),
        (Err(error), _) | (_, Err(error)) => {
            return Check::warn("hook-failures", format!("{error}"), "check the store");
        }
    };
    let mut table: std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>> =
        std::collections::BTreeMap::new();
    let version_of = |data: &Value| {
        data.get("version")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned()
    };
    for event in &failed {
        let kind = event
            .data
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("?");
        *table
            .entry(version_of(&event.data))
            .or_default()
            .entry(kind.to_owned())
            .or_default() += 1;
    }
    for event in &slow {
        *table
            .entry(version_of(&event.data))
            .or_default()
            .entry("slow".to_owned())
            .or_default() += 1;
    }
    let rows: Vec<String> = table
        .iter()
        .map(|(version, kinds)| {
            let counts: Vec<String> = kinds
                .iter()
                .map(|(kind, count)| format!("{kind} {count}"))
                .collect();
            format!("{version}: {}", counts.join(", "))
        })
        .collect();
    let waiting = hook_journal::waiting_lines(d.home.root());
    let detail = format!(
        "in 7 days {} failed and {} slow hook calls{}{}; {waiting} journal lines wait for the tick",
        failed.len(),
        slow.len(),
        if rows.is_empty() { "" } else { " by build: " },
        rows.join("; ")
    );
    let newest = failed.iter().map(|event| event.age_s).min();
    let fix = "read `hook-failures.jsonl` in the home and the `hook-failed` events; docs/internals.md, \"Hook failures\"";
    match newest {
        Some(age) if age <= HOUR_S => Check::fail("hook-failures", detail, fix),
        Some(age) if age <= DAY_S => Check::warn("hook-failures", detail, fix),
        _ => Check::ok("hook-failures", detail),
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use super::*;

    #[test]
    fn the_web_status_tells_online_from_offline_and_localhost_from_the_rest() {
        let online = WebStatus::parse(
            "Web server online with version: 0.46.1. Checked: http://127.0.0.1:8082\n",
        );
        assert!(online.online, "online text");
        assert!(online.on_localhost(), "127.0.0.1 is local");
        let offline = WebStatus::parse("Web server is offline, checked: http://127.0.0.1:8082\n");
        assert!(!offline.online, "offline text");
        assert_eq!(offline.address.as_deref(), Some("127.0.0.1:8082"));
        let lan = WebStatus::parse(
            "Web server online with version: 0.46.1. Checked: http://192.168.1.5:8082",
        );
        assert!(
            lan.online && !lan.on_localhost(),
            "a LAN address is not local"
        );
    }

    #[test]
    fn the_stale_tick_limit_is_the_interval_plus_the_hung_limit() {
        let long = Config::parse_tuned(
            "[machine]\nhost = \"wmux\"\n[tick]\nevery_s = 3600\n",
            "test",
        )
        .unwrap();
        assert_eq!(tick_stale_s(Some(&long)), 3600 + 900, "configured");
        assert_eq!(tick_stale_s(None), 300 + 900, "default");
        assert_eq!(tick_stale_s(Some(&off_config())), 300 + 900, "unset");
    }

    fn off_config() -> Config {
        Config::parse_tuned("[machine]\nhost = \"wmux\"\n", "test").unwrap()
    }
}
