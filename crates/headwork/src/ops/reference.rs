//! The generated `docs/reference.md`: every config key with its default and allowed values, and every command and flag.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context, Result};
use headwork_core::Config;
use headwork_core::config::TUNING_KEYS;
use toml::Table;

const SAMPLE: &str = "[machine]\nhost = \"wmux\"\n\n[project.example]\nmain = \"<main>\"\n";

const PLATFORM_INSTALL_HELP: &str = concat!(
    "Create or replace the scheduled task (Windows) or launchd agent (macOS) that keeps `headwork tick --loop` running, ",
    "and run no tick. Only after the user's `Allow` tap."
);

const PLATFORM_UNINSTALL_HELP: &str =
    "Remove that scheduled task or launchd agent, and run no tick.";

const ENUM_KEYS: &[(&str, &[&str])] = &[
    ("machine.host", &["wmux", "cmux", "zellij"]),
    ("machine.push", &["claude", "none"]),
    ("console.model", &["haiku", "sonnet", "opus", "fable"]),
    ("console.effort", &["low", "medium", "high", "xhigh", "max"]),
    ("layout.mode", &["panes", "tabs", "workspaces"]),
    ("notify.push", &["all", "failures"]),
    ("project.<name>.merge", &["deliver", "human"]),
    ("project.<name>.worktree_new", &["builtin", "<command>"]),
    ("project.<name>.worktree_remove", &["builtin", "<command>"]),
    ("project.<name>.deliver", &["pr", "<command>"]),
    (
        "project.<name>.jobs.<name>.park_policy",
        &["checkpoint", "rerun", "finish"],
    ),
];

/// The config keys that carry a fixed set of values, each with the values it accepts.
#[must_use]
pub const fn enum_keys() -> &'static [(&'static str, &'static [&'static str])] {
    ENUM_KEYS
}

/// The default value of every config key, as TOML, keyed by dotted path. Project keys sit under `project.<name>`.
///
/// # Errors
///
/// Fails when the built-in sample does not parse, which is a bug.
pub fn defaults() -> Result<BTreeMap<String, String>> {
    let config = Config::parse(SAMPLE, "defaults").context("parsing the built-in sample config")?;
    let table = Table::try_from(&config).context("serializing the defaults")?;
    let mut found = BTreeMap::new();
    leaves(&table, &mut Vec::new(), &mut found);
    found.retain(|key, value| key.contains('.') || value != "{}");
    found.remove("machine.host");
    found.remove("project.example.main");
    let mut keys = BTreeMap::new();
    for (key, value) in found {
        keys.insert(key.replacen("project.example", "project.<name>", 1), value);
    }
    keys.insert(
        "machine.host".to_owned(),
        "\"wmux\" on Windows, \"cmux\" on macOS".to_owned(),
    );
    keys.insert("project.<name>.main".to_owned(), "required".to_owned());
    Ok(keys)
}

fn probe(path: &[&str]) -> Option<Vec<String>> {
    let mut root: Table = toml::from_str(SAMPLE).ok()?;
    let mut cursor = &mut root;
    for segment in path {
        let entry = cursor
            .entry((*segment).to_owned())
            .or_insert_with(|| toml::Value::Table(Table::new()));
        cursor = entry.as_table_mut()?;
    }
    cursor.insert("zzz_probe".to_owned(), toml::Value::Boolean(true));
    let error = toml::Value::Table(root)
        .try_into::<Config>()
        .err()?
        .to_string();
    if !error.contains("unknown field") {
        return None;
    }
    let (_, tail) = error.split_once("expected")?;
    let line = tail.lines().next()?;
    Some(
        line.split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect(),
    )
}

fn settable_keys() -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<Vec<String>> = vec![
        Vec::new(),
        vec!["project".to_owned(), "example".to_owned()],
        ["project", "example", "jobs", "job"]
            .map(str::to_owned)
            .to_vec(),
    ];
    while let Some(path) = stack.pop() {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(names) = probe(&refs) else {
            out.push(path.join("."));
            continue;
        };
        for name in names {
            let mut next = path.clone();
            next.push(name);
            stack.push(next);
        }
    }
    out.retain(|key| key != "project" && key != "project.example.jobs");
    out.sort();
    out
}

const ABSENT_DEFAULTS: &[(&str, &str)] = &[
    (
        "machine.shell",
        "none (detected: Git Bash on Windows, `bash` elsewhere)",
    ),
    (
        "machine.host_bin",
        "none (detected: the host's program on `PATH` or in its install folder)",
    ),
    ("machine.push_outbox", "none (no outbox is read)"),
    ("machine.backup_dir", "none (detected: `<home>/backups`)"),
    ("machine.name", "none (`migrate apply --machine` gives it)"),
    (
        "hooks.plugin_dir",
        "none (sessions start without the plugin)",
    ),
    (
        "gates.dir",
        "none (detected: `%LOCALAPPDATA%/heavy-slots` on Windows, `~/.heavy-slots` elsewhere)",
    ),
    ("project.<name>.push", "none (`machine.push` applies)"),
    (
        "project.<name>.done_check.kinds",
        "required with `done_check`",
    ),
    (
        "project.<name>.done_check.command",
        "required with `done_check`",
    ),
    ("project.<name>.jobs.<name>.park_policy", "required"),
    ("project.<name>.jobs.<name>.checkpoint", "none"),
];

fn absent_default(key: &str) -> String {
    ABSENT_DEFAULTS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or_else(|| "none".to_owned(), |(_, text)| (*text).to_owned())
}

fn is_tuning(key: &str) -> bool {
    let segments: Vec<&str> = key
        .split('.')
        .map(|part| if part == "<name>" { "*" } else { part })
        .collect();
    TUNING_KEYS.iter().any(|entry| {
        let tuning: Vec<&str> = entry.path.split('.').collect();
        segments.len() >= tuning.len()
            && tuning
                .iter()
                .zip(&segments)
                .all(|(want, have)| want == have)
    })
}

/// Every config key a user may set, as a dotted path with `<name>` for a project or job name; the tuning constants are left out.
#[must_use]
pub fn config_keys() -> Vec<String> {
    let mut keys: Vec<String> = settable_keys()
        .into_iter()
        .map(|key| {
            key.replacen("project.example", "project.<name>", 1)
                .replacen(".jobs.job", ".jobs.<name>", 1)
        })
        .filter(|key| !is_tuning(key))
        .collect();
    keys.sort();
    keys
}

fn leaves(table: &Table, prefix: &mut Vec<String>, out: &mut BTreeMap<String, String>) {
    for (key, value) in table {
        prefix.push(key.clone());
        match value.as_table().filter(|inner| !inner.is_empty()) {
            Some(inner) => leaves(inner, prefix, out),
            None => {
                out.insert(prefix.join("."), value.to_string());
            }
        }
        prefix.pop();
    }
}

/// The reference document: config keys, then the commands and flags of `command`.
///
/// # Errors
///
/// Fails when the defaults cannot be built.
pub fn render(command: &clap::Command) -> Result<String> {
    let mut text = String::from(
        "# Reference\n\nGenerated by `headwork config reference`; `scripts/check.sh` fails when it differs. Do not edit by hand.\n\n\
         ## Config keys\n\n| Key | Default | Allowed values |\n|---|---|---|\n",
    );
    let defaults = defaults()?;
    for key in config_keys() {
        let cell = defaults.get(&key).map_or_else(
            || absent_default(&key),
            |value| format!("`{}`", value.replace('|', r"\|")),
        );
        let allowed = ENUM_KEYS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, values)| values.join(", "))
            .unwrap_or_default();
        writeln!(text, "| `{key}` | {cell} | {allowed} |")?;
    }
    text.push_str("\n## Commands\n");
    let mut built = command.clone();
    built.build();
    command_section(&built, &mut Vec::new(), &mut text)?;
    Ok(text)
}

fn command_section(
    command: &clap::Command,
    path: &mut Vec<String>,
    text: &mut String,
) -> Result<()> {
    for sub in command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
    {
        path.push(sub.get_name().to_owned());
        writeln!(text, "\n### `headwork {}`\n", path.join(" "))?;
        if let Some(about) = sub.get_about() {
            writeln!(text, "{about}\n")?;
        }
        for arg in sub
            .get_arguments()
            .filter(|arg| !arg.is_hide_set() && arg.get_id() != "help")
        {
            let name = match (arg.get_long(), arg.get_short()) {
                (Some(long), _) => format!("--{long}"),
                (None, Some(short)) => format!("-{short}"),
                (None, None) => format!("<{}>", arg.get_id()),
            };
            let values: Vec<String> = arg
                .get_possible_values()
                .iter()
                .map(|value| value.get_name().to_owned())
                .collect();
            let allowed = if values.is_empty() {
                String::new()
            } else {
                format!(" ({})", values.join("|"))
            };
            let help = match (path.join(" ").as_str(), arg.get_id().as_str()) {
                ("tick", "install") => PLATFORM_INSTALL_HELP.to_owned(),
                ("tick", "uninstall") => PLATFORM_UNINSTALL_HELP.to_owned(),
                _ => arg.get_help().map(ToString::to_string).unwrap_or_default(),
            };
            writeln!(text, "- `{name}`{allowed}: {help}")?;
        }
        command_section(sub, path, text)?;
        path.pop();
    }
    Ok(())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn every_listed_value_parses_for_its_key() {
        for (key, values) in ENUM_KEYS {
            for value in *values {
                if value.starts_with('<') {
                    continue;
                }
                let parts: Vec<&str> = key.split('.').collect();
                let text = match parts.as_slice() {
                    ["machine", name] => format!("[machine]\n{name} = \"{value}\"\n"),
                    [section, name] => format!("[machine]\n[{section}]\n{name} = \"{value}\"\n"),
                    [_, _, name] => {
                        format!("[machine]\n[project.p]\nmain = \"m\"\n{name} = \"{value}\"\n")
                    }
                    _ => format!(
                        "[machine]\n[project.p]\nmain = \"m\"\n[project.p.jobs.j]\npark_policy = \"{value}\"\n"
                    ),
                };
                Config::parse(&text, "test")
                    .unwrap_or_else(|error| panic!("{key} = {value}: {error}"));
            }
        }
    }

    #[test]
    fn every_settable_key_has_a_row_with_a_default() {
        let keys = config_keys();
        for key in [
            "machine.shell",
            "machine.host_bin",
            "machine.push_outbox",
            "machine.backup_dir",
            "hooks.plugin_dir",
            "gates.dir",
            "project.<name>.done_check.command",
            "project.<name>.push",
        ] {
            assert!(keys.iter().any(|own| own == key), "{key} is a settable key");
        }
        let text = render(&clap::Command::new("headwork")).unwrap();
        let defaults = defaults().unwrap();
        for key in &keys {
            assert!(text.contains(&format!("| `{key}` |")), "{key} has a row");
            assert!(
                defaults.contains_key(key) || ABSENT_DEFAULTS.iter().any(|(name, _)| name == key),
                "{key} has no default and no entry in ABSENT_DEFAULTS"
            );
        }
        for (key, _) in ABSENT_DEFAULTS {
            assert!(
                keys.iter().any(|own| own == key),
                "{key} is not a settable key any more"
            );
        }
    }

    #[test]
    fn defaults_name_project_and_machine_keys() {
        let keys = defaults().unwrap();
        assert!(
            keys.contains_key("project.<name>.main"),
            "the project key is listed"
        );
        assert!(keys.contains_key("machine.host"), "the host key is listed");
    }
}
