//! Doctor checks that run only while `[machine] host = "zellij"` (`docs/zellij.md`). All of them read through
//! [`Probe`](super::Probe) and the settings file, so tests run against fakes.

use headwork_core::Config;
use headwork_core::config::{HostKind, ZellijSessions};
use headwork_store::Store;

use super::{Check, Doctor};

/// The oldest Zellij the adapter was checked against.
const MIN_VERSION: [u32; 3] = [0, 46, 1];

/// The hint that moves the Claude hooks from wmux to the machine's own settings.
const HOOKS_FIX: &str = "bash ~/.claude/install.sh machines/<machine> --settings";

/// The checks of a Zellij-hosted machine; none for any other host.
pub(super) fn checks(d: &Doctor<'_>, config: &Config, store: Option<&Store>) -> Vec<Check> {
    let key = sessions_key_check(config, cfg!(windows));
    if config.machine.host != HostKind::Zellij {
        return key.into_iter().collect();
    }
    let program = config.machine.host_bin.as_deref().unwrap_or("zellij");
    let names = workspace_names(config, store);
    let (live, exited) = sessions(d, program);
    let mut found: Vec<Check> = key.into_iter().collect();
    found.extend([
        version_check(d, program),
        exited_check(program, &names, &exited),
        hooks_check(d),
        client_check(d, program, &names, &live),
        locked_check(
            headwork_adapters::host::zellij::config_file()
                .and_then(|file| std::fs::read_to_string(file).ok())
                .as_deref(),
        ),
    ]);
    found
}

/// `[machine] zellij_sessions = "project"` where it has no effect: on another host, or outside Windows, where no hidden
/// client makes a tab and every task falls back to a session of its own. `None` when the key is unset or `"task"`.
pub(super) fn sessions_key_check(config: &Config, windows: bool) -> Option<Check> {
    if config.machine.zellij_sessions != ZellijSessions::Project {
        return None;
    }
    if config.machine.host != HostKind::Zellij {
        return Some(Check::warn(
            "zellij-sessions",
            format!(
                "`machine.zellij_sessions = \"project\"` has no effect on the {} host",
                config.machine.host.as_str()
            ),
            "remove `machine.zellij_sessions` from config.toml",
        ));
    }
    if !windows {
        return Some(Check::warn(
            "zellij-sessions",
            "project sessions make tabs only on Windows; here every task gets a session of its own",
            "remove `machine.zellij_sessions` from config.toml",
        ));
    }
    Some(Check::ok(
        "zellij-sessions",
        "a project's tasks open as tabs of one Zellij session",
    ))
}

/// Whether Zellij starts in locked mode, where the keypress that keeps a session alive on a switch away would reach
/// the pane, so headwork skips it (`docs/decisions/2026-12-16-zellij-untouched-sessions.md`).
pub(super) fn locked_check(config: Option<&str>) -> Check {
    if config.is_some_and(headwork_adapters::host::zellij::default_mode_locked) {
        return Check::warn(
            "zellij-locked",
            "the Zellij config sets `default_mode \"locked\"`: headwork cannot press the key that keeps its sessions \
             alive when you switch away from them, so Zellij deletes the ones you never typed in",
            "start Zellij in normal mode, or leave task sessions with `Ctrl o d` (detach)",
        );
    }
    Check::ok("zellij-locked", "Zellij does not start in locked mode")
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
    names
}

/// The live and the exited sessions `zellij list-sessions -n` prints.
fn sessions(d: &Doctor<'_>, program: &str) -> (Vec<String>, Vec<String>) {
    let text = d
        .probe
        .run(program, &["list-sessions", "-n"])
        .unwrap_or_default();
    let mut live = Vec::new();
    let mut exited = Vec::new();
    for line in text.lines() {
        let Some(name) = line.split_whitespace().next() else {
            continue;
        };
        if line.contains("EXITED") {
            exited.push(name.to_owned());
        } else {
            live.push(name.to_owned());
        }
    }
    (live, exited)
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

fn hooks_check(d: &Doctor<'_>) -> Check {
    let named = super::user_settings(d.claude_dir)
        .and_then(|settings| settings.get("hooks").map(ToString::to_string))
        .is_some_and(|hooks| hooks.contains("wmux-hook.js"));
    if named {
        Check::warn(
            "wmux-hooks",
            "~/.claude/settings.json still has hooks that run wmux-hook.js, and the host is not wmux",
            HOOKS_FIX,
        )
    } else {
        Check::ok("wmux-hooks", "no hook of settings.json runs wmux-hook.js")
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
    fn locked_mode_is_a_warning() {
        assert_eq!(locked_check(None).status, super::super::Status::Ok, "none");
        assert_eq!(
            locked_check(Some("default_mode \"normal\"\n")).status,
            super::super::Status::Ok,
            "normal"
        );
        assert_eq!(
            locked_check(Some("theme \"x\"\ndefault_mode \"locked\"\n")).status,
            super::super::Status::Warn,
            "locked"
        );
    }

    fn parsed(text: &str) -> Result<Config, headwork_core::ConfigError> {
        Config::parse(text, "test")
    }

    #[test]
    fn the_sessions_key_warns_only_where_it_has_no_effect() -> Result<(), headwork_core::ConfigError>
    {
        let unset = parsed("[machine]\nhost = \"zellij\"\n")?;
        assert!(
            sessions_key_check(&unset, true).is_none(),
            "unset: no check"
        );
        let on_zellij = parsed("[machine]\nhost = \"zellij\"\nzellij_sessions = \"project\"\n")?;
        assert!(
            sessions_key_check(&on_zellij, true).is_some_and(|check| check.fix.is_none()),
            "Windows Zellij: fine"
        );
        assert!(
            sessions_key_check(&on_zellij, false).is_some_and(|check| check.fix.is_some()),
            "elsewhere: a warning"
        );
        let on_wmux = parsed("[machine]\nhost = \"wmux\"\nzellij_sessions = \"project\"\n")?;
        assert!(
            sessions_key_check(&on_wmux, true).is_some_and(|check| check.detail.contains("wmux")),
            "another host: a warning naming it"
        );
        Ok(())
    }
}
