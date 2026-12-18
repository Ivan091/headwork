//! The plugin sessions load, written to `<home>/plugin/`.
//!
//! The files `plugin/` holds are embedded in the binary and rendered with the running program's own path in place of
//! `$HEADWORK_EXE`, so every session headwork starts gets them with `--plugin-dir` and the machine-wide marketplace
//! install is not needed (`docs/decisions/2026-12-18-plugin-per-session.md`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::{slashed, stage_file};
use crate::home::Home;

/// The folder under the headwork home that holds the written plugin.
const DIR_NAME: &str = "plugin";

const HOOKS: &str = include_str!("../../../../plugin/hooks/hooks.json");
const MCP: &str = include_str!("../../../../plugin/.mcp.json");
const MANIFEST: &str = include_str!("../../../../plugin/.claude-plugin/plugin.json");

const HOOKS_PLACEHOLDER: &str = "${HEADWORK_EXE:-true}";
const MCP_PLACEHOLDER: &str = "${HEADWORK_EXE:-headwork}";

/// The plugin folder of `home`.
#[must_use]
pub fn dir(home: &Home) -> PathBuf {
    home.root().join(DIR_NAME)
}

/// The files of the plugin as (path inside the folder, text), rendered for the program `exe`.
#[must_use]
pub fn render(exe: &Path) -> [(&'static str, String); 3] {
    let quoted = serde_json::to_string(&slashed(exe)).unwrap_or_default();
    let program = quoted.trim_matches('"');
    [
        (
            "hooks/hooks.json",
            HOOKS.replace(HOOKS_PLACEHOLDER, program),
        ),
        (".mcp.json", MCP.replace(MCP_PLACEHOLDER, program)),
        (".claude-plugin/plugin.json", MANIFEST.to_owned()),
    ]
}

/// Writes the plugin files rendered for `exe` to `<home>/plugin/`, each atomically and only when its bytes differ, and
/// returns the folder.
///
/// # Errors
///
/// Fails when a folder cannot be created or a file cannot be written.
pub fn write(home: &Home, exe: &Path) -> Result<PathBuf> {
    let root = dir(home);
    for (relative, text) in render(exe) {
        let path = root.join(relative);
        if std::fs::read_to_string(&path).is_ok_and(|current| current == text) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        stage_file(&path, &text)?.commit()?;
    }
    Ok(root)
}

/// The plugin folder of a `claude` start, written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The folder, with forward slashes; the session's `HEADWORK_PLUGIN_DIR`.
    pub dir: String,
    /// Whether the start passes it with `--plugin-dir`: not while the user's `settings.json` still enables the plugin
    /// machine-wide, which would load it twice.
    pub pass: bool,
}

impl Loaded {
    /// The folder for `--plugin-dir`, when the start passes it.
    #[must_use]
    pub fn flag(&self) -> Option<&str> {
        self.pass.then_some(self.dir.as_str())
    }
}

/// Writes the plugin for a `claude` start of `home` that runs `exe`.
///
/// # Errors
///
/// Fails when the files cannot be written.
pub fn load(home: &Home, exe: &Path) -> Result<Loaded> {
    let root = write(home, exe)?;
    Ok(Loaded {
        dir: slashed(&root),
        pass: !super::doctor::plugin_enabled_in(home.claude_dir()),
    })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests fail loudly on a bad fixture")]
mod tests {
    use super::*;

    fn home() -> (Home, tempfile::TempDir) {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().join("home"))).unwrap();
        (home, dir)
    }

    #[test]
    fn render_names_the_program_and_escapes_it() {
        let [hooks, mcp, _] = render(Path::new("C:\\a b\\\"q\".exe"));
        assert!(!hooks.1.contains("HEADWORK_EXE"), "{}", hooks.1);
        assert!(!mcp.1.contains("HEADWORK_EXE"), "{}", mcp.1);
        let parsed: serde_json::Value = serde_json::from_str(&hooks.1).unwrap();
        let command = parsed["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert_eq!(command, "\"C:/a b/\"q\".exe\" hook stop");
        let parsed: serde_json::Value = serde_json::from_str(&mcp.1).unwrap();
        assert_eq!(
            parsed["mcpServers"]["headwork"]["command"],
            "C:/a b/\"q\".exe"
        );
    }

    #[test]
    fn write_rewrites_for_a_new_program_repairs_a_file_and_leaves_equal_bytes_alone() {
        let (home, _dir) = home();
        let root = write(&home, Path::new("S:/a/headwork.exe")).unwrap();
        let hooks = root.join("hooks/hooks.json");
        let first = std::fs::metadata(&hooks).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        write(&home, Path::new("S:/a/headwork.exe")).unwrap();
        assert_eq!(
            std::fs::metadata(&hooks).unwrap().modified().unwrap(),
            first
        );
        write(&home, Path::new("S:/b/headwork.exe")).unwrap();
        assert!(
            std::fs::read_to_string(&hooks)
                .unwrap()
                .contains("S:/b/headwork.exe")
        );
        std::fs::write(&hooks, "{").unwrap();
        write(&home, Path::new("S:/b/headwork.exe")).unwrap();
        assert!(
            serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&hooks).unwrap())
                .is_ok()
        );
        let leftovers = std::fs::read_dir(root.join("hooks")).unwrap().count();
        assert_eq!(leftovers, 1, "no temp file stays");
    }
}
