//! The plugin sessions load, written to `<home>/plugin/`.
//!
//! The files `plugin/` holds are embedded in the binary and rendered with the running program's own path in place of
//! `$HEADWORK_EXE`, so every session headwork starts gets them with `--plugin-dir` and the machine-wide marketplace
//! install is not needed (`docs/decisions/2026-12-18-plugin-per-session.md`). The folder also carries the plugin's skills
//! and `settings.json`, the settings layer every start passes with `--settings`
//! (`docs/decisions/2026-12-19-plugin-settings-layer.md`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::{slashed, stage_file};
use crate::home::Home;

/// The folder under the headwork home that holds the written plugin.
const DIR_NAME: &str = "plugin";

const HOOKS: &str = include_str!("../../../../plugin/hooks/hooks.json");
const MCP: &str = include_str!("../../../../plugin/.mcp.json");
const MANIFEST: &str = include_str!("../../../../plugin/.claude-plugin/plugin.json");

const SETTINGS: &str = include_str!("../../../../plugin/settings.json");

/// The skills the plugin ships, as (path inside the plugin folder, text).
const SKILLS: &[(&str, &str)] = &[(
    "skills/todo/SKILL.md",
    include_str!("../../../../plugin/skills/todo/SKILL.md"),
)];

const HOOKS_FILE: &str = "hooks/hooks.json";
const SKILLS_DIR: &str = "skills";
const SETTINGS_FILE: &str = "settings.json";

const HOOKS_PLACEHOLDER: &str = "${HEADWORK_EXE:-true}";
const MCP_PLACEHOLDER: &str = "${HEADWORK_EXE:-headwork}";

/// The plugin folder of `home`.
#[must_use]
pub fn dir(home: &Home) -> PathBuf {
    home.root().join(DIR_NAME)
}

/// The files of the plugin as (path inside the folder, text), rendered for the program `exe`.
#[must_use]
pub fn render(exe: &Path) -> Vec<(&'static str, String)> {
    let quoted = serde_json::to_string(&slashed(exe)).unwrap_or_default();
    let program = quoted.trim_matches('"');
    let mut files = vec![
        (HOOKS_FILE, HOOKS.replace(HOOKS_PLACEHOLDER, program)),
        (".mcp.json", MCP.replace(MCP_PLACEHOLDER, program)),
        (".claude-plugin/plugin.json", MANIFEST.to_owned()),
        (SETTINGS_FILE, SETTINGS.replace(MCP_PLACEHOLDER, program)),
    ];
    files.extend(
        SKILLS
            .iter()
            .map(|(path, text)| (*path, (*text).to_owned())),
    );
    files
}

/// `hooks` with the one that answers dialogs in a live eval home ([`super::eval::answer_dialog`]) beside headwork's own.
fn with_dialog_hook(hooks: &str, exe: &Path) -> Result<String> {
    let mut parsed: serde_json::Value =
        serde_json::from_str(hooks).context("the plugin's hooks are not JSON")?;
    parsed["hooks"]["PreToolUse"]
        .as_array_mut()
        .context("the plugin has no PreToolUse hooks")?
        .push(serde_json::json!({
            "matcher": "AskUserQuestion",
            "hooks": [{
                "type": "command",
                "command": format!("\"{}\" eval answer-dialog", slashed(exe)),
                "timeout": super::eval::HOOK_TIMEOUT_S,
            }],
        }));
    Ok(parsed.to_string())
}

/// The text of `layer` (a settings file) with `pins` (another) on top: objects merge key by key, arrays join with the
/// layer's entries first and no entry twice, and any other value of `pins` wins.
///
/// # Errors
///
/// Fails when either text is not a JSON object.
pub fn merge_settings(layer: &str, pins: &str) -> Result<String> {
    fn merge(base: &mut serde_json::Value, top: serde_json::Value) {
        use serde_json::Value;
        match (base, top) {
            (Value::Object(base), Value::Object(top)) => {
                for (key, value) in top {
                    match base.get_mut(&key) {
                        Some(slot) => merge(slot, value),
                        None => {
                            base.insert(key, value);
                        }
                    }
                }
            }
            (Value::Array(base), Value::Array(top)) => {
                for value in top {
                    if !base.contains(&value) {
                        base.push(value);
                    }
                }
            }
            (slot, value) => *slot = value,
        }
    }
    let mut merged: serde_json::Value =
        serde_json::from_str(layer).context("the settings layer is not JSON")?;
    let top: serde_json::Value =
        serde_json::from_str(pins).context("the pinned settings are not JSON")?;
    if !merged.is_object() || !top.is_object() {
        anyhow::bail!("settings are not JSON objects");
    }
    merge(&mut merged, top);
    Ok(merged.to_string())
}

/// The settings layer written for `home`: `<home>/plugin/settings.json`.
#[must_use]
pub fn settings_path(home: &Home) -> PathBuf {
    dir(home).join(SETTINGS_FILE)
}

/// The text of the settings layer rendered for `exe`.
#[must_use]
pub fn settings_text(exe: &Path) -> String {
    render(exe)
        .into_iter()
        .find_map(|(path, text)| (path == SETTINGS_FILE).then_some(text))
        .unwrap_or_default()
}

fn remove_stale_skills(root: &Path) -> Result<()> {
    fn walk(dir: &Path, root: &Path) -> Result<bool> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(true);
        };
        let mut empty = true;
        for entry in entries {
            let path = entry
                .with_context(|| format!("reading {}", dir.display()))?
                .path();
            if path.is_dir() {
                if walk(&path, root)? {
                    std::fs::remove_dir(&path)
                        .with_context(|| format!("removing {}", path.display()))?;
                } else {
                    empty = false;
                }
                continue;
            }
            let shipped = path
                .strip_prefix(root)
                .ok()
                .map(slashed)
                .is_some_and(|relative| SKILLS.iter().any(|(known, _)| *known == relative));
            if shipped {
                empty = false;
            } else {
                std::fs::remove_file(&path)
                    .with_context(|| format!("removing {}", path.display()))?;
            }
        }
        Ok(empty)
    }
    let skills = root.join(SKILLS_DIR);
    if skills.is_dir() {
        walk(&skills, root)?;
    }
    Ok(())
}

/// Writes the plugin files rendered for `exe` to `<home>/plugin/`, each atomically and only when its bytes differ, and
/// returns the folder.
///
/// # Errors
///
/// Fails when a folder cannot be created or a file cannot be written.
pub fn write(home: &Home, exe: &Path) -> Result<PathBuf> {
    let root = dir(home);
    for (relative, mut text) in render(exe) {
        if relative == HOOKS_FILE && home.is_live() {
            text = with_dialog_hook(&text, exe)?;
        }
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
    remove_stale_skills(&root)?;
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
    /// The settings layer file, with forward slashes, passed with `--settings` on every start.
    pub settings: String,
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
        settings: slashed(&settings_path(home)),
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
        let files = render(Path::new("C:\\a b\\\"q\".exe"));
        let text = |name: &str| {
            files
                .iter()
                .find(|(path, _)| *path == name)
                .unwrap()
                .1
                .clone()
        };
        let (hooks, mcp) = (("", text("hooks/hooks.json")), ("", text(".mcp.json")));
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
    fn only_a_live_eval_home_gets_the_hook_that_answers_dialogs() {
        let dir = crate::test_tmp::tempdir();
        let home = Home::at(Some(dir.path().join("target/headwork-eval/case"))).unwrap();
        let hooks = || -> serde_json::Value {
            let root = write(&home, Path::new("S:/a/headwork.exe")).unwrap();
            serde_json::from_str(&std::fs::read_to_string(root.join(HOOKS_FILE)).unwrap()).unwrap()
        };
        let before = hooks();
        let own = before["hooks"]["PreToolUse"].as_array().unwrap().clone();
        assert!(!before.to_string().contains("answer-dialog"), "{before}");
        std::fs::write(home.root().join(crate::home::LIVE_MARKER), "").unwrap();
        let live = hooks();
        let entries = live["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(entries[..own.len()], own[..], "headwork's own stay");
        let added = &entries[own.len()];
        assert_eq!(added["matcher"], "AskUserQuestion", "{added}");
        let hook = &added["hooks"][0];
        assert_eq!(
            hook["command"], "\"S:/a/headwork.exe\" eval answer-dialog",
            "{added}"
        );
        assert!(hook["timeout"].as_u64().unwrap() > 600, "{added}");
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

    #[test]
    fn the_settings_layer_allows_the_programs_clean_and_reap_and_the_skill_is_written() {
        let (home, _dir) = home();
        let root = write(&home, Path::new("S:/a b/headwork.exe")).unwrap();
        let layer: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(settings_path(&home)).unwrap()).unwrap();
        let allow: Vec<&str> = layer["permissions"]["allow"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert_eq!(
            allow,
            [
                "Bash(\"S:/a b/headwork.exe\" clean*)",
                "Bash(headwork clean*)",
                "Bash(\"S:/a b/headwork.exe\" reap*)",
                "Bash(headwork reap*)",
            ]
        );
        assert_eq!(layer.as_object().unwrap().len(), 1, "only permissions");
        let skill = std::fs::read_to_string(root.join("skills/todo/SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: todo\n"), "{skill}");
        assert!(settings_text(Path::new("S:/a b/headwork.exe")).contains("S:/a b/headwork.exe"));
    }

    #[test]
    fn write_removes_skill_files_the_binary_no_longer_ships_and_keeps_the_rest() {
        let (home, _dir) = home();
        let root = write(&home, Path::new("S:/a/headwork.exe")).unwrap();
        let old = root.join("skills/gone/SKILL.md");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "x").unwrap();
        let stray = root.join("skills/todo/extra.md");
        std::fs::write(&stray, "x").unwrap();
        write(&home, Path::new("S:/a/headwork.exe")).unwrap();
        assert!(!old.exists());
        assert!(
            !root.join("skills/gone").exists(),
            "the empty folder goes too"
        );
        assert!(!stray.exists());
        assert!(root.join("skills/todo/SKILL.md").is_file());
        assert!(root.join("hooks/hooks.json").is_file());
    }

    #[test]
    fn the_guard_is_asked_about_every_tool_it_reads() {
        let hooks: serde_json::Value = serde_json::from_str(HOOKS).unwrap();
        let named: Vec<&str> = hooks["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["matcher"].as_str().unwrap().split('|'))
            .collect();
        for tool in [
            "Bash",
            "PowerShell",
            "Monitor",
            "Edit",
            "Write",
            "AskUserQuestion",
        ] {
            assert!(named.contains(&tool), "{tool} in {named:?}");
        }
    }

    #[test]
    fn a_write_or_edit_reaches_the_post_tool_hook_that_records_scratchpad_files() {
        let hooks: serde_json::Value = serde_json::from_str(HOOKS).unwrap();
        let named: Vec<&str> = hooks["hooks"]["PostToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["matcher"].as_str().unwrap().split('|'))
            .collect();
        for tool in ["Edit", "Write", "MultiEdit"] {
            assert!(named.contains(&tool), "{tool} in {named:?}");
        }
    }

    #[test]
    fn merge_settings_joins_arrays_and_lets_the_pins_win_scalars() {
        let layer = r#"{"permissions":{"allow":["a","b"]}}"#;
        let pins = r#"{"model":"m","permissions":{"defaultMode":"auto","allow":["b","c"]}}"#;
        let merged: serde_json::Value =
            serde_json::from_str(&merge_settings(layer, pins).unwrap()).unwrap();
        assert_eq!(merged["model"], "m");
        assert_eq!(merged["permissions"]["defaultMode"], "auto");
        assert_eq!(
            merged["permissions"]["allow"],
            serde_json::json!(["a", "b", "c"])
        );
        assert!(merge_settings("[]", pins).is_err());
        assert!(merge_settings(layer, "nope").is_err());
    }
}
