//! `config check` and `config show`: the hand-written `~/.headwork/config.toml` and where each key of the effective
//! config comes from (`docs/decisions/2026-12-07-retire-config-sync.md`).

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Context, Result};
use headwork_core::Platform;
use headwork_core::config::HostKind;
use serde::Serialize;
use toml::{Table, Value};

use crate::home::Home;

/// Whether a terminal host runs on an OS: wmux on Windows, wmux or Zellij elsewhere; Zellij on all of them; cmux is retired and suits none.
#[must_use]
pub const fn host_suits(host: HostKind, platform: Platform) -> bool {
    match platform {
        Platform::Windows => matches!(host, HostKind::Wmux | HostKind::Zellij),
        Platform::MacOs => matches!(host, HostKind::Zellij),
        Platform::Unix => !matches!(host, HostKind::Cmux),
    }
}

/// The result of `config check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    /// Whether `config.toml` loads as a config.
    pub ok: bool,
    /// What is wrong.
    pub problems: Vec<String>,
}

impl fmt::Display for CheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ok {
            writeln!(f, "config.toml is valid")?;
        }
        for problem in &self.problems {
            writeln!(f, "problem: {problem}")?;
        }
        Ok(())
    }
}

/// Parses `config.toml` with the project overlays and detection, and checks the host against the OS.
#[must_use]
pub fn check(home: &Home, platform: Platform) -> CheckReport {
    let mut problems = Vec::new();
    match home.load_config() {
        Ok(config) => {
            if !host_suits(config.machine.host, platform) {
                problems.push(format!(
                    "machine.host is {:?}, which does not run on this OS",
                    config.machine.host
                ));
            }
        }
        Err(error) => problems.push(format!("{error:#}")),
    }
    CheckReport {
        ok: problems.is_empty(),
        problems,
    }
}

/// The text of `config.toml`.
///
/// # Errors
///
/// Fails when the file cannot be read.
pub fn read_text(home: &Home) -> Result<String> {
    let path = home.config_path();
    std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
}

/// Replaces `old_text` with `new_text` in `config.toml`, which must hold it exactly once.
///
/// The file is copied to [`crate::ops::hook::CONSOLE_CONFIG_BACKUP`] first and written back as it was when [`check`]
/// fails afterwards.
///
/// # Errors
///
/// Fails when `old_text` is empty, missing or found more than once, the file cannot be read or written, or the check of
/// the edited file fails (the message holds the check's problems and says the edit was rolled back).
pub fn edit(home: &Home, old_text: &str, new_text: &str, platform: Platform) -> Result<String> {
    let before = read_text(home)?;
    if old_text.is_empty() {
        anyhow::bail!("`old_text` is empty; name the text to replace");
    }
    match before.matches(old_text).count() {
        0 => anyhow::bail!(
            "`old_text` is not in config.toml; read it with `config_show` and copy it exactly"
        ),
        1 => {}
        many => anyhow::bail!(
            "`old_text` occurs {many} times in config.toml; add surrounding lines so it occurs once"
        ),
    }
    let path = home.config_path();
    let backup = path.with_file_name(crate::ops::hook::CONSOLE_CONFIG_BACKUP);
    std::fs::write(&backup, &before).with_context(|| format!("writing {}", backup.display()))?;
    std::fs::write(&path, before.replacen(old_text, new_text, 1))
        .with_context(|| format!("writing {}", path.display()))?;
    let report = check(home, platform);
    if report.ok {
        return Ok(report.to_string());
    }
    std::fs::write(&path, &before).with_context(|| format!("restoring {}", path.display()))?;
    anyhow::bail!("config.toml was put back as it was; the check said:\n{report}")
}

/// A line per leaf of the effective config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownKey {
    /// The dotted key.
    pub key: String,
    /// `file` when `config.toml` sets it, `detected` when a project's key comes from its repository, `default` otherwise.
    pub layer: String,
    /// The value as TOML.
    pub value: String,
}

fn leaves(table: &Table, prefix: &mut Vec<String>, out: &mut BTreeMap<String, String>) {
    for (key, value) in table {
        prefix.push(key.clone());
        match value {
            Value::Table(inner) if !inner.is_empty() => leaves(inner, prefix, out),
            Value::Table(_)
            | Value::String(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Boolean(_)
            | Value::Datetime(_)
            | Value::Array(_) => {
                out.insert(prefix.join("."), value.to_string());
            }
        }
        prefix.pop();
    }
}

fn file_leaves(home: &Home) -> Result<BTreeMap<String, String>> {
    let path = home.config_path();
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let table: Table =
        toml::from_str(&text).with_context(|| format!("{} is not TOML", path.display()))?;
    let mut found = BTreeMap::new();
    leaves(&table, &mut Vec::new(), &mut found);
    Ok(found)
}

/// The keys `config.toml` sets, and the project keys the repositories fill in, each with where it came from.
///
/// # Errors
///
/// Fails when `config.toml` is missing or not TOML, or does not load as a config.
pub fn show_origins(home: &Home) -> Result<Vec<ShownKey>> {
    let set = file_leaves(home)?;
    let effective = Table::try_from(&home.load_config()?).context("serializing the config")?;
    let mut all = BTreeMap::new();
    leaves(&effective, &mut Vec::new(), &mut all);
    let mut shown: BTreeMap<String, ShownKey> = set
        .into_iter()
        .map(|(key, value)| {
            let entry = ShownKey {
                key: key.clone(),
                layer: "file".to_owned(),
                value,
            };
            (key, entry)
        })
        .collect();
    for (key, value) in all {
        if key.starts_with("project.") && !shown.contains_key(&key) && is_detected(&key) {
            let entry = ShownKey {
                key: key.clone(),
                layer: "detected".to_owned(),
                value,
            };
            shown.insert(key, entry);
        }
    }
    Ok(shown.into_values().collect())
}

fn is_detected(key: &str) -> bool {
    let mut parts = key.splitn(3, '.');
    let leaf = parts.nth(2).unwrap_or_default();
    headwork_core::config::DETECTED_KEYS.contains(&leaf)
}

/// Every key the config accepts: the value in effect, with `set` when `config.toml` sets it and `default` when not.
///
/// A key under `[project.<name>]` is listed once for each configured project.
///
/// # Errors
///
/// Fails when `config.toml` is missing or not TOML.
pub fn show_defaults(home: &Home) -> Result<Vec<ShownKey>> {
    let mut shown: BTreeMap<String, ShownKey> = super::reference::defaults()?
        .into_iter()
        .filter(|(key, _)| !key.starts_with("project."))
        .map(|(key, value)| {
            let entry = ShownKey {
                key: key.clone(),
                layer: "default".to_owned(),
                value,
            };
            (key, entry)
        })
        .collect();
    for (key, value) in file_leaves(home)? {
        shown.insert(
            key.clone(),
            ShownKey {
                key,
                layer: "set".to_owned(),
                value,
            },
        );
    }
    Ok(shown.into_values().collect())
}

#[cfg(test)]
mod host_suits_tests {
    use super::*;

    #[test]
    fn zellij_suits_every_platform_and_cmux_none() {
        for platform in [Platform::Windows, Platform::MacOs, Platform::Unix] {
            assert!(
                host_suits(HostKind::Zellij, platform),
                "zellij on {platform:?}"
            );
            assert!(
                !host_suits(HostKind::Cmux, platform),
                "cmux on {platform:?}"
            );
        }
        assert!(
            host_suits(HostKind::Wmux, Platform::Windows),
            "wmux on Windows"
        );
        assert!(
            !host_suits(HostKind::Wmux, Platform::MacOs),
            "wmux on macOS"
        );
    }
}
