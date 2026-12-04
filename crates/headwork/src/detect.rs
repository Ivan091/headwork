//! What a project's main checkout shows about itself: the facts the project keys are detected from
//! (`headwork_core::config::DETECTED_KEYS`).
//!
//! It only reads files, so loading the config in a hook stays cheap: `origin` comes from the checkout's git config, not
//! from a `git` process.

use std::path::{Path, PathBuf};

use headwork_core::config::{Detected, Repo};

const MIGRATION_FOLDERS: &[&str] = &["crates/store/migrations", "db/migrations"];

/// The facts the checkout at `main` shows.
#[must_use]
pub fn detect(main: &Path) -> Detected {
    let origin = origin_url(main).and_then(|url| Repo::from_remote(&url));
    let is_headwork = main.join("crates/headwork/Cargo.toml").is_file()
        && origin
            .as_ref()
            .is_some_and(|repo| repo.as_str().rsplit('/').next() == Some("headwork"));
    Detected {
        worktree_script: main.join("scripts/worktree.sh").is_file(),
        ship_script: main.join("scripts/ship.sh").is_file(),
        origin,
        is_headwork,
        migrations: MIGRATION_FOLDERS
            .iter()
            .find(|folder| main.join(folder).is_dir())
            .map(|folder| (*folder).to_owned()),
    }
}

fn git_dir(main: &Path) -> Option<PathBuf> {
    let dot_git = main.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let linked = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let linked = if linked.is_absolute() {
        linked
    } else {
        main.join(linked)
    };
    let common = std::fs::read_to_string(linked.join("commondir")).ok()?;
    Some(linked.join(common.trim()))
}

fn origin_url(main: &Path) -> Option<String> {
    let text = std::fs::read_to_string(git_dir(main)?.join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_origin = line.replace(' ', "") == "[remote\"origin\"]";
        } else if in_origin
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "url"
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn checkout(config: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), config).unwrap();
        dir
    }

    #[test]
    fn origin_comes_from_the_git_config() {
        let dir = checkout(concat!(
            "[core]
	url = nope
[remote \"upstream\"]
	url = git@github.com:a/up.git
",
            "[remote \"origin\"]
	url = git@github.com:Ivan091/demo.git
",
        ));
        let found = detect(dir.path());
        assert_eq!(
            found.origin.map(|repo| repo.as_str().to_owned()).as_deref(),
            Some("Ivan091/demo")
        );
        assert!(!found.ship_script && !found.worktree_script && !found.is_headwork);
    }

    #[test]
    fn scripts_and_migrations_are_found() {
        let dir = checkout("");
        std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("scripts/ship.sh"), "").unwrap();
        std::fs::create_dir_all(dir.path().join("crates/store/migrations")).unwrap();
        let found = detect(dir.path());
        assert!(found.ship_script && !found.worktree_script);
        assert_eq!(found.origin, None);
        assert_eq!(found.migrations.as_deref(), Some("crates/store/migrations"));
    }
}
