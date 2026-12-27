//! The agent runtime (design section 4.3): how a Claude Code session is started and how it learns who it is.

use headwork_core::{Effort, Model, PermissionMode};

/// The Claude session id, read by hooks and the MCP server.
pub const ENV_SESSION: &str = "HEADWORK_SESSION";
/// `worker`, set by the launcher for older binaries; headwork never reads it, the role comes from the store's row of
/// the session.
pub const ENV_ROLE: &str = "HEADWORK_ROLE";
/// The task's id.
pub const ENV_TASK: &str = "HEADWORK_TASK";
/// The headwork home, so tools started inside the session use the same store.
pub const ENV_HOME: &str = "HEADWORK_HOME";

/// The `headwork` program, so the plugin's hooks can call it without `PATH`.
pub const ENV_EXE: &str = "HEADWORK_EXE";

/// The folder of the plugin headwork wrote for the sessions it starts, so a `claude` started from one can load it.
pub const ENV_PLUGIN_DIR: &str = "HEADWORK_PLUGIN_DIR";

/// The login token of the live eval tier on its way from `headwork eval run` to the `launch` of a session. Only the
/// terminal session of an eval home keeps it ([`crate::host::zellij`]).
pub const ENV_EVAL_TOKEN: &str = "HEADWORK_EVAL_TOKEN";

/// The long-lived login token Claude Code reads before any other login.
pub const ENV_CLAUDE_TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// The folder Claude Code keeps its configuration, state file and transcripts in, instead of `~/.claude`.
pub const ENV_CLAUDE_CONFIG_DIR: &str = "CLAUDE_CONFIG_DIR";

/// The switches that send Claude Code to another provider, and the other ways to hand it a login.
const LOGIN_OVERRIDES: [&str; 8] = [
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
];

/// Whether the variable `name` would redirect or replace the login of a session of an eval home.
///
/// Those are every `ANTHROPIC_*`, the login token, the configuration folder and the provider switches, in any case, as
/// Windows reads names.
#[must_use]
pub fn replaces_eval_login(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("ANTHROPIC_")
        || name == ENV_CLAUDE_TOKEN
        || name == ENV_CLAUDE_CONFIG_DIR
        || LOGIN_OVERRIDES.contains(&name.as_str())
}

/// Makes Claude Code print OSC 8 hyperlinks.
///
/// Claude Code wraps `<file:///...>` autolinks and Markdown links in them, the only links the Zellij terminal opens on
/// click; it does not recognise that terminal and prints plain text without this variable.
pub const ENV_FORCE_HYPERLINK: &str = "FORCE_HYPERLINK";

/// Sets [`ENV_FORCE_HYPERLINK`] to `1` on a `claude` command unless headwork's own environment already sets it.
pub fn force_hyperlink(command: &mut std::process::Command) -> &mut std::process::Command {
    force_hyperlink_unless(command, std::env::var_os(ENV_FORCE_HYPERLINK).is_some())
}

/// [`force_hyperlink`] with the inherited state given: the variable is left to the environment when `inherited`.
pub fn force_hyperlink_unless(
    command: &mut std::process::Command,
    inherited: bool,
) -> &mut std::process::Command {
    if !inherited {
        command.env(ENV_FORCE_HYPERLINK, "1");
    }
    command
}

/// The program a pane starts.
pub const CLAUDE: &str = "claude";

/// How to start one `claude` session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeLaunch<'a> {
    /// The fixed session id.
    pub session_id: &'a str,
    /// Continue the session with this id instead of starting it.
    pub resume: bool,
    /// The session's name, also its Remote Control name.
    pub name: &'a str,
    /// Start with Remote Control.
    pub remote_control: bool,
    /// The model; claude's own default (the user's settings) when absent.
    pub model: Option<Model>,
    /// The effort; claude's own default when absent.
    pub effort: Option<Effort>,
    /// The permission mode.
    pub permission_mode: PermissionMode,
    /// A plugin folder to load for this session only (`--plugin-dir`).
    pub plugin_dir: Option<&'a str>,
    /// A settings file layered over the user's for this session only (`--settings`).
    pub settings: Option<&'a str>,
    /// The first prompt.
    pub prompt: &'a str,
}

impl ClaudeLaunch<'_> {
    /// The argv, program first.
    #[must_use]
    pub fn argv(&self) -> Vec<String> {
        self.argv_with(&[])
    }

    /// The argv with `extra` flags before the prompt, program first.
    #[must_use]
    pub fn argv_with(&self, extra: &[String]) -> Vec<String> {
        let mut argv = vec![CLAUDE.to_owned()];
        argv.push(
            if self.resume {
                "--resume"
            } else {
                "--session-id"
            }
            .to_owned(),
        );
        argv.push(self.session_id.to_owned());
        if self.remote_control {
            argv.extend(["--remote-control".to_owned(), self.name.to_owned()]);
        }
        argv.extend(["-n".to_owned(), self.name.to_owned()]);
        if let Some(model) = self.model {
            argv.extend(["--model".to_owned(), model.as_str().to_owned()]);
        }
        argv.extend([
            "--permission-mode".to_owned(),
            self.permission_mode.as_str().to_owned(),
        ]);
        if let Some(effort) = self.effort {
            argv.extend(["--effort".to_owned(), effort.as_str().to_owned()]);
        }
        if let Some(dir) = self.plugin_dir {
            argv.extend(["--plugin-dir".to_owned(), dir.to_owned()]);
        }
        if let Some(settings) = self.settings {
            argv.extend(["--settings".to_owned(), settings.to_owned()]);
        }
        argv.extend(extra.iter().cloned());
        argv.extend(["--".to_owned(), self.prompt.to_owned()]);
        argv
    }
}

#[cfg(test)]
mod hyperlink_tests {
    use super::*;
    use std::process::Command;

    fn value(command: &Command) -> Option<String> {
        command
            .get_envs()
            .find(|(name, _)| *name == ENV_FORCE_HYPERLINK)
            .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
    }

    #[test]
    fn the_variable_is_set_to_one_when_the_environment_has_none() {
        let mut command = Command::new(CLAUDE);
        force_hyperlink_unless(&mut command, false);
        assert_eq!(value(&command), Some("1".to_owned()), "FORCE_HYPERLINK");
    }

    #[test]
    fn an_inherited_value_is_left_alone() {
        let mut command = Command::new(CLAUDE);
        force_hyperlink_unless(&mut command, true);
        assert_eq!(value(&command), None, "FORCE_HYPERLINK");
    }
}

#[cfg(test)]
mod login_tests {
    use super::*;

    #[test]
    fn what_would_replace_the_eval_login_is_told_apart() {
        for name in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "anthropic_base_url",
            ENV_CLAUDE_TOKEN,
            ENV_CLAUDE_CONFIG_DIR,
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ] {
            assert!(replaces_eval_login(name), "{name}");
        }
        for name in [
            "PATH",
            "CLAUDE_CODE_USE_POWERSHELL_TOOL",
            "MY_ANTHROPIC_KEY",
        ] {
            assert!(!replaces_eval_login(name), "{name}");
        }
    }
}
