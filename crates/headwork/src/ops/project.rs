//! `project add`, `project remove` and `project list`: registering a project without writing its `[project.<name>]` table by
//! hand (`docs/decisions/2026-12-20-project-add-remove-list.md`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use headwork_adapters::spawn::Logged;
use headwork_core::names::ProjectName;
use serde::Serialize;

use crate::home::Home;
use crate::ops::config_file;

/// The line printed after a change: a config kept in another place must be updated there.
pub const VERSIONED_COPY_NOTE: &str = "if this machine's config is versioned elsewhere, update that copy \
     (on this machine claude-config's `sync-config`)";

/// A registered project as `project list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedProject {
    /// The project name.
    pub name: String,
    /// The main checkout as the config writes it.
    pub main: String,
    /// The keys detected from the repository, as `key = value`.
    pub detected: Vec<String>,
}

fn git_output(folder: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(args)
        .output_logged()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn same_folder(left: &Path, right: &Path) -> bool {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical(left) == canonical(right)
}

/// The name a repository gets: its `origin` repository name, else the folder name, as a kebab-case name.
fn derived_name(main: &Path) -> Result<ProjectName> {
    let from_origin = crate::detect::detect(main)
        .origin
        .and_then(|repo| repo.as_str().rsplit('/').next().map(str::to_owned));
    let raw = from_origin
        .or_else(|| {
            main.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let mut name = String::new();
    for character in raw.to_lowercase().chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            name.push(character);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_matches('-');
    ProjectName::new(name)
        .with_context(|| format!("`{raw}` is not a usable project name; pass one with `--name`"))
}

/// Registers the repository holding `path` (the current folder when absent) and returns the line to print.
///
/// # Errors
///
/// Fails when `path` is not in a git repository, is a worktree of a known project, is already registered, or the name is
/// taken or invalid, or the edited config does not pass its check.
pub fn add(home: &Home, path: Option<&Path>, name: Option<&str>) -> Result<String> {
    let folder = path.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let Some(top) = git_output(&folder, &["rev-parse", "--show-toplevel"]) else {
        bail!("{} is not inside a git repository", folder.display());
    };
    let main = PathBuf::from(&top);
    let config = home.load_config()?;
    let known: Vec<(String, PathBuf)> = config
        .projects
        .iter()
        .map(|(name, project)| (name.to_string(), home.expand(&project.main)))
        .collect();
    if let Some((existing, _)) = known.iter().find(|(_, known)| same_folder(known, &main)) {
        bail!("{top} is already registered as project `{existing}`");
    }
    let common = git_output(
        &main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    if let Some(owner) = common
        .as_deref()
        .map(Path::new)
        .and_then(Path::parent)
        .filter(|owner| !same_folder(owner, &main))
        && let Some((existing, _)) = known.iter().find(|(_, known)| same_folder(known, owner))
    {
        bail!("{top} is a worktree of project `{existing}`; register the main checkout instead");
    }
    let name = match name {
        Some(given) => ProjectName::new(given)
            .with_context(|| format!("`{given}` is not a valid project name"))?,
        None => derived_name(&main)?,
    };
    if known.iter().any(|(existing, _)| existing == name.as_str()) {
        bail!("project `{name}` already exists; pass another name with `--name`");
    }
    let main_value = toml::Value::String(top.clone()).to_string();
    config_file::rewrite(home, |before| {
        let mut text = before.to_owned();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.trim().is_empty() {
            text.push('\n');
        }
        text.extend(["[project.", name.as_str(), "]\nmain = ", &main_value, "\n"]);
        Ok(text)
    })?;
    Ok(format!(
        "added project `{name}` at {top}; {VERSIONED_COPY_NOTE}\n"
    ))
}

/// The header text of a table line, `project.x` for `[project.x]`, or `None` for any other line.
fn table_header(line: &str) -> Option<String> {
    let inner = line.trim().strip_prefix('[')?;
    if inner.starts_with('[') {
        return None;
    }
    let inner = inner.split(']').next()?;
    Some(
        inner
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '"')
            .collect(),
    )
}

fn is_project_table(header: &str, name: &str) -> bool {
    header == format!("project.{name}") || header.starts_with(&format!("project.{name}."))
}

/// `text` without the `[project.<name>]` table and its sub-tables.
fn without_project(text: &str, name: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            skipping = table_header(line).is_some_and(|header| is_project_table(&header, name));
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        return String::new();
    }
    let mut out = kept.join("\n");
    out.push('\n');
    out
}

/// Removes the table of project `name` and returns the line to print.
///
/// # Errors
///
/// Fails when the project is not configured, a task of it is live, or the edited config does not pass its check.
pub fn remove(home: &Home, name: &str) -> Result<String> {
    let config = home.load_config()?;
    if !config.projects.keys().any(|known| known.as_str() == name) {
        bail!("no project named `{name}`");
    }
    let live = home.open_store()?.live_task_count(name)?;
    if live > 0 {
        bail!("project `{name}` has {live} live task(s); close them first");
    }
    config_file::rewrite(home, |before| Ok(without_project(before, name)))?;
    Ok(format!("removed project `{name}`; {VERSIONED_COPY_NOTE}\n"))
}

/// Every configured project with its main checkout and detected keys.
///
/// # Errors
///
/// Fails when the config does not load.
pub fn list(home: &Home) -> Result<Vec<ListedProject>> {
    let config = home.load_config()?;
    let shown = config_file::show_origins(home)?;
    Ok(config
        .projects
        .iter()
        .map(|(name, project)| {
            let prefix = format!("project.{name}.");
            ListedProject {
                name: name.to_string(),
                main: project.main.clone(),
                detected: shown
                    .iter()
                    .filter(|key| key.layer == "detected")
                    .filter_map(|key| {
                        key.key
                            .strip_prefix(&prefix)
                            .map(|leaf| format!("{leaf} = {}", key.value))
                    })
                    .collect(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_a_table_and_its_sub_tables_only() {
        let text = "[machine]\nx = 1\n\n[project.a]\nmain = \"/a\"\n\n[project.a.extra]\ny = 2\n\n[project.b]\nmain = \"/b\"\n";
        assert_eq!(
            without_project(text, "a"),
            "[machine]\nx = 1\n\n[project.b]\nmain = \"/b\"\n"
        );
    }

    #[test]
    fn a_name_that_is_a_prefix_is_kept() {
        let text = "[project.ab]\nmain = \"/ab\"\n\n[project.a]\nmain = \"/a\"\n";
        assert_eq!(without_project(text, "a"), "[project.ab]\nmain = \"/ab\"\n");
    }

    #[test]
    fn removing_the_last_table_leaves_an_empty_file() {
        assert_eq!(without_project("[project.a]\nmain = \"/a\"\n", "a"), "");
    }
}
