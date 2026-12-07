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

/// Whether a terminal host runs on an OS: wmux on Windows, cmux on macOS, either elsewhere; Zellij on all of them.
#[must_use]
pub const fn host_suits(host: HostKind, platform: Platform) -> bool {
    match platform {
        Platform::Windows => matches!(host, HostKind::Wmux | HostKind::Zellij),
        Platform::MacOs => matches!(host, HostKind::Cmux | HostKind::Zellij),
        Platform::Unix => true,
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
