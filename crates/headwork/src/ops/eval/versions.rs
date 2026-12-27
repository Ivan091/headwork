//! The hash of the Claude configuration the runs were made under.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest as _, Sha256};

/// The files and folders of the configuration folder that shape what a session does.
pub(super) const SETTINGS_FILE: &str = "settings.json";
const FILES: [&str; 4] = ["AGENTS.md", "CLAUDE.md", "machine.md", SETTINGS_FILE];
const FOLDERS: [&str; 2] = ["skills", "agents"];

/// `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub(super) fn config_dir() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    var("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| {
        var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|home| Path::new(&home).join(".claude"))
    })
}

/// Every configuration file in `dir`, links followed: its relative path and where it is, sorted; a missing one is skipped.
pub(super) fn config_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files: Vec<(String, PathBuf)> = FILES
        .iter()
        .map(|&name| (name.to_owned(), dir.join(name)))
        .filter(|(_, path)| path.is_file())
        .collect();
    let mut seen = BTreeSet::new();
    for folder in FOLDERS {
        walk(&dir.join(folder), folder, &mut seen, &mut files)?;
    }
    files.sort();
    Ok(files)
}

/// The SHA-256 of the relative path and content of every configuration file in `dir`.
pub(super) fn config_hash(dir: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    for (name, path) in config_files(dir)? {
        let content =
            std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update(content.len().to_le_bytes());
        hash.update(&content);
    }
    let mut hex = String::new();
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").context("writing the hash")?;
    }
    Ok(hex)
}

/// Adds the files under `folder`; `seen` holds the real folders walked, so a link back up ends the walk.
fn walk(
    folder: &Path,
    relative: &str,
    seen: &mut BTreeSet<PathBuf>,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let Ok(real) = std::fs::canonicalize(folder) else {
        return Ok(());
    };
    if !real.is_dir() || !seen.insert(real) {
        return Ok(());
    }
    let reading = || format!("reading {}", folder.display());
    let mut entries = std::fs::read_dir(folder)
        .with_context(reading)?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(reading)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = format!("{relative}/{}", entry.file_name().to_string_lossy());
        if path.is_dir() {
            walk(&path, &name, seen, files)?;
        } else if path.is_file() {
            files.push((name, path));
        }
    }
    Ok(())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn the_hash_follows_the_named_files_and_folders_only() {
        let dir = tempdir();
        let hash = || config_hash(dir.path()).unwrap();
        let empty = hash();
        std::fs::write(dir.path().join("history.jsonl"), "x").unwrap();
        assert_eq!(hash(), empty, "another file");
        std::fs::create_dir_all(dir.path().join("skills/a")).unwrap();
        std::fs::write(dir.path().join("skills/a/SKILL.md"), "one").unwrap();
        let skill = hash();
        assert_ne!(skill, empty, "a skill");
        std::fs::write(dir.path().join("CLAUDE.md"), "two").unwrap();
        assert_ne!(hash(), skill, "a named file");
    }
}
