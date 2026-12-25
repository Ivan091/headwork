//! Doctor checks that run only of the Zellij host (`docs/zellij.md`). All of them read through
//! [`Probe`](super::Probe) and the settings file, so tests run against fakes.

use std::collections::BTreeSet;
use std::path::Path;

use headwork_adapters::host::zellij::{
    ALL_SESSION, has_sidebar_pane, parse_exited_sessions, parse_sessions,
};
use headwork_core::Config;
use headwork_core::config::ZellijSessions;
use headwork_store::Store;

use super::{Check, Doctor, Probe};
use crate::ops::hidden::HiddenSession;
use crate::ops::sidebar;
use crate::ops::update::sha256_file;

/// The oldest Zellij the adapter was checked against.
const MIN_VERSION: [u32; 3] = [0, 46, 1];

/// The checks of a Zellij-hosted machine.
pub(super) fn checks(d: &Doctor<'_>, config: &Config, store: Option<&Store>) -> Vec<Check> {
    let key = sessions_key_check(config);
    let program = config.machine.host_bin.as_deref().unwrap_or("zellij");
    let names = workspace_names(config, store);
    let (live, exited) = sessions(d, program);
    let mut found: Vec<Check> = key.into_iter().collect();
    if config.machine.zellij_sidebar {
        found.push(sidebar_check(
            d.probe,
            d.home.root(),
            sidebar::PLUGIN_SHA256,
            program,
            store,
            &live,
        ));
    }
    found.extend([
        version_check(d, program),
        exited_check(program, &names, &exited),
        client_check(d, program, &names, &live),
        hidden_check(d, config, store),
        quit_key_check(config_text().as_deref()),
    ]);
    found
}

/// Names every session this process cannot reach, with the command that ends it.
fn hidden_check(d: &Doctor<'_>, config: &Config, store: Option<&Store>) -> Check {
    const ID: &str = "zellij-hidden";
    let hidden = match (d.host)(config)
        .and_then(|host| host.unreachable_sessions().map_err(anyhow::Error::from))
    {
        Ok(hidden) => hidden,
        Err(error) => {
            return Check::warn(
                ID,
                format!("cannot tell whether a Zellij session is hidden: {error:#}"),
                "see the `host` check",
            );
        }
    };
    if hidden.is_empty() {
        return Check::ok(ID, "every live Zellij session can be reached");
    }
    let places = store
        .and_then(|store| store.live_places().ok())
        .unwrap_or_default();
    let found: Vec<HiddenSession> = hidden
        .iter()
        .map(|session| HiddenSession::of(session, &places))
        .collect();
    Check::warn(
        ID,
        found
            .iter()
            .map(HiddenSession::what)
            .collect::<Vec<_>>()
            .join("; "),
        found
            .iter()
            .map(HiddenSession::fix)
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// `[machine] zellij_sessions = "project"` or `"one"`: reports which tasks open as tabs of one session, on every OS
/// (the hidden client is a console on Windows and a pty elsewhere). `None` when the key is unset or `"task"`.
pub(super) fn sessions_key_check(config: &Config) -> Option<Check> {
    let detail = match config.machine.zellij_sessions {
        ZellijSessions::Task => return None,
        ZellijSessions::Project => "a project's tasks open as tabs of one Zellij session",
        ZellijSessions::One => {
            "every task, desk and console opens as a tab of the Zellij session headwork-all"
        }
    };
    Some(Check::ok("zellij-sessions", detail))
}

/// With the sidebar on: the pinned plugin file, the current layout, and the sidebar pane in each live session that
/// holds a headwork session. `sha256` is the checksum the plugin must have.
fn sidebar_check(
    probe: &dyn Probe,
    root: &Path,
    sha256: &str,
    program: &str,
    store: Option<&Store>,
    live: &[String],
) -> Check {
    let installed = sidebar::of_home(root);
    let fix = "run `headwork sidebar install`";
    if !sha256_file(&installed.plugin()).is_ok_and(|found| found == sha256) {
        return Check::warn(
            "zellij-sidebar",
            format!(
                "{} is missing or has another checksum",
                installed.plugin().display()
            ),
            fix,
        );
    }
    let wanted = sidebar::layout_text(&installed.plugin());
    if std::fs::read_to_string(installed.layout()).ok() != Some(wanted) {
        return Check::warn(
            "zellij-sidebar",
            format!("{} is missing or old", installed.layout().display()),
            fix,
        );
    }
    let without: Vec<String> = headwork_sessions(store)
        .into_iter()
        .filter(|name| live.contains(name))
        .filter(|name| {
            probe
                .run(
                    program,
                    &["-s", name, "action", "list-panes", "--json", "--all"],
                )
                .is_some_and(|text| has_sidebar_pane(&text).is_ok_and(|found| !found))
        })
        .collect();
    if without.is_empty() {
        Check::ok(
            "zellij-sidebar",
            "installed, and every headwork session has it",
        )
    } else {
        Check::warn(
            "zellij-sidebar",
            format!("no sidebar pane in: {}", without.join(", ")),
            "restart it to get the sidebar",
        )
    }
}

/// The host sessions that hold a live headwork session.
fn headwork_sessions(store: Option<&Store>) -> BTreeSet<String> {
    store
        .and_then(|store| store.live_session_surfaces().ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|surface| surface.rsplit_once(':'))
        .map(|(session, _)| session.to_owned())
        .collect()
}

fn workspace_names(config: &Config, store: Option<&Store>) -> Vec<String> {
    let mut names: Vec<String> = config
        .projects
        .keys()
        .map(|project| project.as_str().to_owned())
        .collect();
    if let Some(board) = store.and_then(|store| store.board(false).ok()) {
        names.extend(board.tasks.iter().map(|row| row.task.name.to_string()));
    }
    if config.machine.zellij_sessions == ZellijSessions::One {
        names.push(ALL_SESSION.to_owned());
    }
    names
}

/// The live and the exited sessions `zellij list-sessions -n` prints.
fn sessions(d: &Doctor<'_>, program: &str) -> (Vec<String>, Vec<String>) {
    let text = d
        .probe
        .run(program, &["list-sessions", "-n"])
        .unwrap_or_default();
    (parse_sessions(&text), parse_exited_sessions(&text))
}

/// The three numbers of `zellij 0.46.1`.
fn parse_version(text: &str) -> Option<[u32; 3]> {
    let word = text.split_whitespace().find(|word| {
        word.chars()
            .next()
            .is_some_and(|first| first.is_ascii_digit())
    })?;
    let mut parts = word.split('.').map(|part| {
        part.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .ok()
    });
    Some([
        parts.next()??,
        parts.next()??,
        parts.next().flatten().unwrap_or(0),
    ])
}

fn version_check(d: &Doctor<'_>, program: &str) -> Check {
    let minimum = MIN_VERSION.map(|part| part.to_string()).join(".");
    let fix =
        format!("install Zellij {minimum} or newer, or set `machine.host_bin` in config.toml");
    let Some(text) = d.probe.run(program, &["--version"]) else {
        return Check::warn("zellij-version", "`zellij --version` did not run", fix);
    };
    match parse_version(&text) {
        Some(found) if found >= MIN_VERSION => Check::ok("zellij-version", text.trim().to_owned()),
        Some(_) => Check::warn(
            "zellij-version",
            format!("{} is older than {minimum}", text.trim()),
            fix,
        ),
        None => Check::warn(
            "zellij-version",
            format!("cannot read a version from `{}`", text.trim()),
            fix,
        ),
    }
}

fn exited_check(program: &str, names: &[String], exited: &[String]) -> Check {
    let stale: Vec<&String> = exited.iter().filter(|name| names.contains(name)).collect();
    if stale.is_empty() {
        return Check::ok(
            "zellij-exited",
            "no exited Zellij session carries a headwork workspace name",
        );
    }
    let listed: Vec<&str> = stale.iter().map(|name| name.as_str()).collect();
    Check::warn(
        "zellij-exited",
        format!(
            "exited sessions that would be resurrected under a headwork workspace name: {}",
            listed.join(", ")
        ),
        format!(
            "run `{program} delete-session <name>` for each; the next spawn also deletes them before creating"
        ),
    )
}

/// The text of the Zellij config file this machine reads: `ZELLIJ_CONFIG_FILE`, else `config.kdl` in `ZELLIJ_CONFIG_DIR`,
/// else in the default config folder (`%APPDATA%/Zellij/config` on Windows, `$XDG_CONFIG_HOME/zellij` or
/// `~/.config/zellij` elsewhere). `None` when there is no such file, so Zellij uses its built-in defaults.
fn config_text() -> Option<String> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let path = env("ZELLIJ_CONFIG_FILE")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let dir = env("ZELLIJ_CONFIG_DIR")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    if cfg!(windows) {
                        env("APPDATA")
                            .map(|base| std::path::PathBuf::from(base).join("Zellij/config"))
                    } else {
                        env("XDG_CONFIG_HOME")
                            .map(|base| std::path::PathBuf::from(base).join("zellij"))
                            .or_else(|| {
                                env("HOME").map(|home| {
                                    std::path::PathBuf::from(home).join(".config/zellij")
                                })
                            })
                    }
                })?;
            Some(dir.join("config.kdl"))
        })?;
    std::fs::read_to_string(path).ok()
}

/// What a Zellij config does with `Ctrl q`, read from its text.
///
/// Zellij's built-in default binds it to `Quit` in `shared_except "locked"`, which ends the whole session for every client.
/// Only a `bind` or `unbind` that names `"Ctrl q"` directly in `keybinds` or in a `shared` or `shared_except` block
/// decides it (the last one winning); a bind inside one mode block (`normal`, `pane`) leaves the others on `Quit`, and a
/// `clear-defaults=true` counts only on the `keybinds` node itself. This is a text scan, not a KDL parser: what it cannot
/// place, it reads as still quitting.
fn ctrl_q_quits(config: Option<&str>) -> bool {
    let Some(text) = config else {
        return true;
    };
    let tokens = tokens(text);
    let mut quits = true;
    let mut stack: Vec<String> = Vec::new();
    let mut node: Option<String> = None;
    let mut fresh = true;
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        at += 1;
        match token.as_str() {
            "\n" => fresh = true,
            "}" => {
                stack.pop();
                fresh = true;
            }
            "{" => {
                stack.push(node.take().unwrap_or_default());
                fresh = true;
            }
            word if fresh => {
                fresh = false;
                node = Some(word.to_owned());
                if word != "bind" && word != "unbind" {
                    continue;
                }
                let unbind = word == "unbind";
                let mut names_ctrl_q = false;
                while let Some(key) = tokens.get(at).filter(|key| key.starts_with('"')) {
                    names_ctrl_q |= key == "\"Ctrl q\"";
                    at += 1;
                }
                let mut body_quits = false;
                if tokens.get(at).is_some_and(|token| token == "{") {
                    let mut depth = 0_u32;
                    while let Some(inner) = tokens.get(at) {
                        at += 1;
                        match inner.as_str() {
                            "{" => depth += 1,
                            "}" => depth = depth.saturating_sub(1),
                            "\n" => {}
                            action => body_quits |= action == "Quit",
                        }
                        if depth == 0 {
                            break;
                        }
                    }
                }
                let decides = stack
                    .last()
                    .is_some_and(|parent| parent == "keybinds" || parent.starts_with("shared"));
                if names_ctrl_q && decides {
                    quits = !unbind && body_quits;
                }
                node = None;
                fresh = true;
            }
            word => {
                if node.as_deref() == Some("keybinds")
                    && stack.is_empty()
                    && matches!(word, "clear-defaults=true" | "clear-defaults=#true")
                {
                    quits = false;
                }
            }
        }
    }
    quits
}

/// The tokens of KDL text without its `//` comments: quoted strings (quotes kept), braces, bare words, and `"\n"` where a
/// line or a `;` ends.
fn tokens(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut word = String::new();
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if quoted {
                word.push(c);
                if c == '"' {
                    found.push(std::mem::take(&mut word));
                    quoted = false;
                }
            } else if c == '/' && chars.peek() == Some(&'/') {
                break;
            } else if c == '"' {
                if !word.is_empty() {
                    found.push(std::mem::take(&mut word));
                }
                word.push(c);
                quoted = true;
            } else if matches!(c, '{' | '}') {
                if !word.is_empty() {
                    found.push(std::mem::take(&mut word));
                }
                found.push(c.to_string());
            } else if c.is_whitespace() || c == ';' {
                if !word.is_empty() {
                    found.push(std::mem::take(&mut word));
                }
                if c == ';' {
                    found.push("\n".to_owned());
                }
            } else {
                word.push(c);
            }
        }
        if !word.is_empty() {
            found.push(word);
        }
        found.push("\n".to_owned());
    }
    found
}

/// The top-level `on_quit` option of a Zellij config: what the quit prompt or the quit action does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OnQuit {
    AskQuit,
    AskDetach,
    Quit,
    Detach,
}

/// The top-level `on_quit` of the config text; `AskQuit` (Zellij's default) when it is missing, commented out, nested or
/// not one of the four known values.
fn on_quit(config: Option<&str>) -> OnQuit {
    let Some(text) = config else {
        return OnQuit::AskQuit;
    };
    let tokens = tokens(text);
    let mut depth = 0_usize;
    let mut fresh = true;
    let mut found = OnQuit::AskQuit;
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        at += 1;
        match token.as_str() {
            "\n" => fresh = true,
            "{" => {
                depth += 1;
                fresh = true;
            }
            "}" => {
                depth = depth.saturating_sub(1);
                fresh = true;
            }
            "on_quit" if fresh && depth == 0 => {
                fresh = false;
                let value = tokens.get(at).map(|value| value.trim_matches('"'));
                found = match value {
                    Some("detach") => OnQuit::Detach,
                    Some("quit") => OnQuit::Quit,
                    Some("ask_detach") => OnQuit::AskDetach,
                    _ => OnQuit::AskQuit,
                };
            }
            _ => fresh = false,
        }
    }
    found
}

/// Warns when `Ctrl q` still quits Zellij: one key press on the attached client ends the session, and with
/// `zellij_sessions = "project"` that is `headwork-control` with every desk and the console in it. `on_quit "detach"`
/// turns that key into a detach; `on_quit "ask_detach"` leaves a prompt whose preselected answer detaches.
fn quit_key_check(config: Option<&str>) -> Check {
    const FIX: &str = "in config.kdl set `on_quit \"detach\"`, or bind the key to Detach: \
                       `keybinds { shared_except \"locked\" { bind \"Ctrl q\" { Detach; } } }`";
    if !ctrl_q_quits(config) {
        return Check::ok(
            "zellij-quit-key",
            "`Ctrl q` does not quit the Zellij session",
        );
    }
    match on_quit(config) {
        OnQuit::Detach => Check::ok("zellij-quit-key", "Ctrl q detaches (on_quit \"detach\")"),
        OnQuit::AskDetach => Check::warn(
            "zellij-quit-key",
            "`Ctrl q` asks (on_quit \"ask_detach\"): Enter detaches, but picking quit on the prompt still ends the whole \
             session, including `headwork-control`, and Zellij logs nothing",
            FIX,
        ),
        OnQuit::AskQuit | OnQuit::Quit => Check::warn(
            "zellij-quit-key",
            "`Ctrl q` is bound to `Quit` in the Zellij config (the built-in default): pressing it on the attached client ends \
             the whole session, including `headwork-control`, and Zellij logs nothing",
            FIX,
        ),
    }
}

fn client_check(d: &Doctor<'_>, program: &str, names: &[String], live: &[String]) -> Check {
    let ours: Vec<&String> = live.iter().filter(|name| names.contains(name)).collect();
    if ours.is_empty() {
        return Check::ok("zellij-client", "no headwork session is running");
    }
    let attached = ours.iter().any(|name| {
        d.probe
            .run(program, &["-s", name, "action", "list-clients"])
            .is_some_and(|text| text.lines().skip(1).any(|line| !line.trim().is_empty()))
    });
    if attached {
        Check::ok(
            "zellij-client",
            "a client is attached to a headwork session",
        )
    } else {
        Check::ok(
            "zellij-client",
            "no client is attached to any headwork session: notices and the push outbox wait for one; open the Zellij app \
             (%LOCALAPPDATA%/Zellij/zellij-terminal.exe, Start Menu \"Zellij\")",
        )
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(parse_version("zellij 0.46.1\n"), Some([0, 46, 1]), "plain");
        assert_eq!(
            parse_version("zellij 0.47.0-dev"),
            Some([0, 47, 0]),
            "suffix"
        );
        assert_eq!(parse_version("zellij 1.2"), Some([1, 2, 0]), "two parts");
        assert_eq!(parse_version("zellij"), None, "none");
        assert!(parse_version("zellij 0.45.9") < Some(MIN_VERSION), "older");
    }

    #[test]
    fn ctrl_q_quits_unless_the_config_rebinds_it() {
        let detach = "keybinds {\n    shared_except \"locked\" {\n        bind \"Ctrl q\" { Detach; }\n    }\n}\n";
        let quit = "keybinds {\n    shared_except \"locked\" {\n        bind \"Ctrl q\" { Quit; }\n    }\n}\n";
        let cases = [
            (None, true, "no file: the built-in default"),
            (
                Some("theme \"dracula\"\n"),
                true,
                "no keybinds: the default",
            ),
            (Some(detach), false, "rebound to Detach"),
            (Some(quit), true, "bound to Quit"),
            (
                Some("keybinds {\n shared { unbind \"Ctrl q\" }\n}\n"),
                false,
                "unbound",
            ),
            (
                Some(
                    "keybinds clear-defaults=true {\n normal { bind \"Ctrl g\" { SwitchToMode \"locked\"; } }\n}\n",
                ),
                false,
                "defaults cleared, nothing on the key",
            ),
            (
                Some("keybinds {\n // bind \"Ctrl q\" { Detach; }\n}\n"),
                true,
                "a commented-out rebinding does not count",
            ),
            (
                Some("keybinds {\n bind \"Ctrl a\" { Detach; }\n}\n"),
                true,
                "another key",
            ),
            (
                Some("keybinds {\n unbind \"Ctrl q\"\n bind \"Ctrl q\" { Quit; }\n}\n"),
                true,
                "the last binding wins",
            ),
            (
                Some("keybinds {\n normal {\n bind \"Ctrl q\" { Detach; }\n }\n}\n"),
                true,
                "a bind in one mode leaves the other modes on Quit",
            ),
            (
                Some(
                    "keybinds {\n normal clear-defaults=true {\n bind \"Ctrl g\" { Detach; }\n }\n}\n",
                ),
                true,
                "clear-defaults on a mode block is not the global one",
            ),
            (
                Some(
                    "keybinds clear-defaults=#true {\n normal { bind \"Ctrl g\" { Detach; } }\n}\n",
                ),
                false,
                "the KDL v2 boolean",
            ),
            (
                Some("keybinds { shared_except \"locked\" { bind \"Ctrl q\" { Detach; }; }; }"),
                false,
                "braces and semicolons on one line",
            ),
        ];
        for (text, expected, why) in cases {
            assert_eq!(ctrl_q_quits(text), expected, "{why}");
        }
    }

    #[test]
    fn the_quit_key_check_is_a_warning_naming_the_control_session() {
        let warn = quit_key_check(None);
        assert!(
            warn.fix
                .as_deref()
                .is_some_and(|fix| fix.contains("Detach")),
            "{warn:?}"
        );
        assert!(warn.detail.contains("headwork-control"), "{warn:?}");
        assert!(
            quit_key_check(Some("keybinds {\n bind \"Ctrl q\" { Detach; }\n}\n"))
                .fix
                .is_none()
        );
    }

    #[test]
    fn on_quit_decides_what_ctrl_q_does() {
        let detach_bind = "keybinds {\n bind \"Ctrl q\" { Detach; }\n}\n";
        let cases = [
            (None, OnQuit::AskQuit, true, "no file"),
            (Some("theme \"x\"\n"), OnQuit::AskQuit, true, "no on_quit"),
            (
                Some("on_quit \"ask_quit\"\n"),
                OnQuit::AskQuit,
                true,
                "ask_quit",
            ),
            (
                Some("on_quit \"ask_detach\"\n"),
                OnQuit::AskDetach,
                true,
                "ask_detach",
            ),
            (Some("on_quit \"quit\"\n"), OnQuit::Quit, true, "quit"),
            (Some("on_quit \"detach\"\n"), OnQuit::Detach, true, "detach"),
            (
                Some("// on_quit \"detach\"\n"),
                OnQuit::AskQuit,
                true,
                "commented out",
            ),
            (
                Some("keybinds {\n on_quit \"detach\"\n}\n"),
                OnQuit::AskQuit,
                true,
                "nested is not the option",
            ),
        ];
        for (text, expected, quits, why) in cases {
            assert_eq!(on_quit(text), expected, "{why}");
            assert_eq!(ctrl_q_quits(text), quits, "{why}");
        }
        let has_fix = |text: &str| quit_key_check(Some(text)).fix.is_some();
        assert!(!has_fix("on_quit \"detach\"\n"), "detach is ok");
        assert!(has_fix("on_quit \"ask_detach\"\n"), "ask_detach warns");
        assert!(has_fix("on_quit \"quit\"\n"), "quit warns");
        assert!(has_fix("// on_quit \"detach\"\n"), "commented out warns");
        assert!(
            !has_fix(&format!("on_quit \"quit\"\n{detach_bind}")),
            "a Detach binding passes whatever on_quit says"
        );
        let ok = quit_key_check(Some("on_quit \"detach\"\n"));
        assert!(ok.detail.contains("on_quit \"detach\""), "{ok:?}");
        let warn = quit_key_check(Some("on_quit \"ask_detach\"\n"));
        assert!(warn.detail.contains("Enter detaches"), "{warn:?}");
        let fix = warn.fix.unwrap_or_default();
        assert!(fix.contains("on_quit") && fix.contains("Detach"), "{fix}");
    }

    fn parsed(text: &str) -> Result<Config, headwork_core::ConfigError> {
        Config::parse(text, "test")
    }

    #[test]
    fn the_sessions_key_reports_ok_when_set_to_project() -> Result<(), headwork_core::ConfigError> {
        let unset = parsed("[machine]\n")?;
        assert!(sessions_key_check(&unset).is_none(), "unset: no check");
        let on_zellij = parsed("[machine]\nzellij_sessions = \"project\"\n")?;
        assert!(
            sessions_key_check(&on_zellij).is_some_and(|check| check.fix.is_none()),
            "project: ok, no fix"
        );
        Ok(())
    }

    #[test]
    fn the_one_session_is_a_workspace_name_only_in_its_mode()
    -> Result<(), headwork_core::ConfigError> {
        let one = parsed("[machine]\nzellij_sessions = \"one\"\n")?;
        assert_eq!(workspace_names(&one, None), [ALL_SESSION]);
        let project = parsed("[machine]\nzellij_sessions = \"project\"\n")?;
        assert_eq!(workspace_names(&project, None), Vec::<String>::new());
        Ok(())
    }

    #[derive(Debug)]
    struct Panes(&'static str);

    impl Probe for Panes {
        fn run(&self, _program: &str, _args: &[&str]) -> Option<String> {
            Some(self.0.to_owned())
        }

        fn which(&self, _program: &str) -> Option<std::path::PathBuf> {
            None
        }

        fn pids_named(&self, _image: &str) -> Option<Vec<u32>> {
            None
        }
    }

    const NO_RAIL: &str = r#"[{"id":0,"is_plugin":false,"title":"bash"}]"#;

    const RAIL: &str = r#"[{"id":1,"is_plugin":true,"title":"zj_radar"}]"#;

    #[test]
    fn the_sidebar_check_judges_the_layout_and_each_sessions_panes() {
        let root = crate::test_tmp::tempdir();
        let path = root.path().join("state.db");
        let store = Store::open(&path).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                concat!(
                    "INSERT INTO sessions (id, role, rc_name, runtime, host, host_surface, state, started_at) ",
                    "VALUES ('s', 'desk', 'desk', 'pane', 'zellij', 'hw:1', 'live', 't')"
                ),
                [],
            )
            .unwrap();
        let installed = sidebar::of_home(root.path());
        std::fs::create_dir_all(sidebar::folder(root.path())).unwrap();
        std::fs::write(installed.plugin(), b"fake plugin").unwrap();
        let sha256 = sha256_file(&installed.plugin()).unwrap();
        let live = ["hw".to_owned()];
        let check = |panes: &'static str| {
            sidebar_check(
                &Panes(panes),
                root.path(),
                &sha256,
                "zellij",
                Some(&store),
                &live,
            )
        };

        let missing = check(RAIL);
        assert!(missing.detail.contains("sidebar.kdl"), "{missing:?}");
        assert!(missing.fix.is_some(), "{missing:?}");
        std::fs::write(installed.layout(), "layout {}").unwrap();
        let old = check(RAIL);
        assert!(old.detail.contains("missing or old"), "{old:?}");
        assert!(old.fix.is_some(), "{old:?}");

        std::fs::write(
            installed.layout(),
            sidebar::layout_text(&installed.plugin()),
        )
        .unwrap();
        let without = check(NO_RAIL);
        assert_eq!(without.detail, "no sidebar pane in: hw");
        assert!(without.fix.is_some(), "{without:?}");
        let with = check(RAIL);
        assert_eq!(with.detail, "installed, and every headwork session has it");
        assert!(with.fix.is_none(), "{with:?}");
    }
}
