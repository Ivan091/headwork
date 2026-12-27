//! What the live tier adds to a run: the login token, the Claude configuration folder of the eval home and the end of its
//! terminal session.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::timed;
use serde_json::{Map, Value, json};

use super::run::copy;
use super::versions::{SETTINGS_FILE, config_files};
use super::{BIN_DIR, PROJECTS_DIR};
use crate::home::{Home, LIVE_MARKER};

/// The file of the ordinary `~/.headwork` the user saves the token in.
const TOKEN_FILE: &str = "claude-eval-token";

/// How long `claude --version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the terminal session may take to be gone after it was ended, and how often to look.
const END_WAIT: Duration = Duration::from_secs(10);
const END_POLL: Duration = Duration::from_millis(200);

/// Settings that would log a session in another way, start a program of the user's own folder, or fetch plugins the
/// copied folder does not hold.
const DROPPED_SETTINGS: [&str; 4] = [
    "apiKeyHelper",
    "statusLine",
    "enabledPlugins",
    "extraKnownMarketplaces",
];

/// The login token of the live tier. It shows itself to nobody: its `Debug` holds no part of it.
#[derive(Clone)]
pub(super) struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(hidden)")
    }
}

impl Token {
    /// The token saved in `folder`; an error says how to make one and never what the file holds.
    pub(super) fn read(folder: &Path) -> Result<Self> {
        let path = folder.join(TOKEN_FILE);
        let text = std::fs::read_to_string(&path).with_context(|| {
            format!(
                "the live tier needs a login token in {}: run `claude setup-token` in a terminal of your own and save the token \
                 it prints as that file's only line",
                path.display()
            )
        })?;
        let token = text.trim_start_matches('\u{feff}').trim();
        if token.is_empty() || token.contains(char::is_whitespace) {
            bail!(
                "{} does not hold one token on one line: run `claude setup-token` again and save only the token",
                path.display()
            );
        }
        Ok(Self(token.to_owned()))
    }

    /// The token, for the environment of a command.
    pub(super) fn expose(&self) -> &str {
        &self.0
    }

    /// Whether `bytes` hold the token.
    pub(super) fn is_in(&self, bytes: &[u8]) -> bool {
        bytes
            .windows(self.0.len())
            .any(|window| window == self.0.as_bytes())
    }
}

/// What every live run needs.
#[derive(Debug, Clone)]
pub(super) struct Live {
    pub(super) token: Token,
    /// The user's Claude configuration folder, copied for each run.
    pub(super) config: PathBuf,
    /// The headwork under test.
    pub(super) binary: PathBuf,
}

impl Live {
    /// The token of the ordinary `~/.headwork`, for sessions configured as `config` is.
    pub(super) fn new(config: Option<PathBuf>, binary: &Path) -> Result<Self> {
        let user = std::env::home_dir().context("the user's home folder is unknown")?;
        Ok(Self {
            token: Token::read(&user.join(".headwork"))?,
            config: config.context("the user's Claude configuration folder is unknown")?,
            binary: binary.to_owned(),
        })
    }

    /// Makes the eval home at `home` a live one: marked, with its Claude folder, and with the headwork under test found
    /// before the installed one.
    pub(super) fn prepare(&self, home: &Path) -> Result<()> {
        let marker = home.join(LIVE_MARKER);
        std::fs::write(&marker, "").with_context(|| format!("writing {}", marker.display()))?;
        let program = format!("headwork{}", std::env::consts::EXE_SUFFIX);
        copy(&self.binary, &home.join(BIN_DIR).join(program))?;
        copy_config(&self.config, &home.join("claude"), home)
    }
}

/// Copies the configuration at `from` to `to`, links followed, with the settings a session of the eval home `home` needs
/// and the state that skips Claude Code's first-start screens.
fn copy_config(from: &Path, to: &Path, home: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let mut settings = Value::Object(Map::new());
    for (name, path) in config_files(from)? {
        if name == SETTINGS_FILE {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            settings = serde_json::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()))?;
        } else {
            copy(&path, &to.join(name))?;
        }
    }
    let settings = eval_settings(settings, home)?;
    super::report::write_json(&to.join(SETTINGS_FILE), &settings)?;
    super::report::write_json(&to.join(".claude.json"), &first_start())
}

/// Claude Code's state before its first start here: the welcome and theme screens done.
/// Folder trust is headwork's to add, as for any session.
fn first_start() -> Value {
    json!({ "hasCompletedOnboarding": true })
}

/// The user's `settings` for the eval home `home`: no Remote Control, no other login, and none of the instructions that lie
/// in the folders above the home, which are those of the checkout it is in.
fn eval_settings(settings: Value, home: &Path) -> Result<Value> {
    let Value::Object(mut settings) = settings else {
        bail!("the user's settings.json is not a JSON object");
    };
    for key in DROPPED_SETTINGS {
        settings.remove(key);
    }
    settings.insert("remoteControlAtStartup".to_owned(), Value::Bool(false));
    if let Some(Value::Object(env)) = settings.get_mut("env") {
        env.retain(|name, _| !headwork_adapters::runtime::replaces_eval_login(name));
    }
    let excludes = settings
        .entry("claudeMdExcludes")
        .or_insert_with(|| Value::Array(Vec::new()));
    let Value::Array(excludes) = excludes else {
        bail!("`claudeMdExcludes` of the user's settings.json is not a list");
    };
    excludes.extend(instructions_above(home).into_iter().map(Value::String));
    Ok(Value::Object(settings))
}

/// Every place Claude Code looks for instructions in the folders above `home`.
fn instructions_above(home: &Path) -> Vec<String> {
    home.ancestors()
        .skip(1)
        .flat_map(|folder| {
            [
                "CLAUDE.md",
                "CLAUDE.local.md",
                ".claude/CLAUDE.md",
                ".claude/rules/**",
            ]
            .map(|name| super::super::slashed(&folder.join(name)))
        })
        .collect()
}

/// What `claude --version` prints: the claude a session finds on `PATH`.
pub(super) fn claude_version() -> Result<String> {
    let ran = timed::run(
        Command::new(headwork_adapters::runtime::CLAUDE).arg("--version"),
        VERSION_TIMEOUT,
    )
    .context("running `claude --version`")?;
    if !ran.success() {
        bail!("`claude --version` failed: {}", ran.printed());
    }
    Ok(ran.stdout.trim().to_owned())
}

/// Ends the terminal session of the eval home, when it has one; fails when it is still there afterwards.
pub(super) fn end_session(home: &Home) -> Result<()> {
    let session = home.eval_session().context("not an eval home")?;
    let host = super::super::host_for(home, &home.load_config()?)?;
    let deadline = Instant::now() + END_WAIT;
    while !host.end_own_session()? {
        if Instant::now() >= deadline {
            bail!("the terminal session {session} is still there");
        }
        std::thread::sleep(END_POLL);
    }
    Ok(())
}

/// What the search for the token in a home saw.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Leaks {
    /// The files that hold the token.
    pub(super) found: Vec<String>,
    /// The files and folders that could not be read, each with why.
    pub(super) unread: Vec<String>,
}

/// How the search reads the disk.
#[derive(Clone, Copy)]
struct Disk {
    list: fn(&Path) -> io::Result<Vec<PathBuf>>,
    read: fn(&Path) -> io::Result<Vec<u8>>,
}

fn list(folder: &Path) -> io::Result<Vec<PathBuf>> {
    std::fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect()
}

const DISK: Disk = Disk {
    list,
    read: |path| std::fs::read(path),
};

impl Leaks {
    /// Notes that `path` could not be read, unless it is gone.
    fn unread(&mut self, path: &Path, error: &io::Error) {
        if error.kind() != io::ErrorKind::NotFound {
            self.unread
                .push(format!("{} ({error})", super::super::slashed(path)));
        }
    }

    fn scan(&mut self, path: &Path, token: &Token, disk: Disk) {
        if path.is_dir() {
            match (disk.list)(path) {
                Ok(entries) => {
                    for entry in entries {
                        self.scan(&entry, token, disk);
                    }
                }
                Err(error) => self.unread(path, &error),
            }
        } else {
            match (disk.read)(path) {
                Ok(bytes) if token.is_in(&bytes) => self.found.push(super::super::slashed(path)),
                Ok(_) => {}
                Err(error) => self.unread(path, &error),
            }
        }
    }
}

/// The files of the eval home at `home` that hold `token`, and those that could not be searched; its programs and projects
/// are not read.
pub(super) fn leaks(home: &Path, token: &Token) -> Leaks {
    search(home, token, DISK)
}

fn search(home: &Path, token: &Token, disk: Disk) -> Leaks {
    let mut seen = Leaks::default();
    match (disk.list)(home) {
        Ok(entries) => {
            for entry in entries {
                if !entry
                    .file_name()
                    .is_some_and(|name| name == BIN_DIR || name == PROJECTS_DIR)
                {
                    seen.scan(&entry, token, disk);
                }
            }
        }
        Err(error) => seen.unread(home, &error),
    }
    seen.found.sort();
    seen.unread.sort();
    seen
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use crate::test_tmp::tempdir;

    const SECRET: &str = "sk-ant-oat01-secret";

    fn token() -> Token {
        Token(SECRET.to_owned())
    }

    #[test]
    fn a_missing_or_malformed_token_file_names_the_step_and_not_the_content() {
        let dir = tempdir();
        let missing = format!("{:#}", Token::read(dir.path()).unwrap_err());
        assert!(missing.contains("claude setup-token"), "{missing}");
        assert!(missing.contains(TOKEN_FILE), "{missing}");
        for text in ["", " \n", &format!("{SECRET}\n{SECRET}\n")] {
            std::fs::write(dir.path().join(TOKEN_FILE), text).unwrap();
            let refused = format!("{:#}", Token::read(dir.path()).unwrap_err());
            assert!(refused.contains("claude setup-token"), "{refused}");
            assert!(!refused.contains(SECRET), "the content stays unsaid");
        }
        std::fs::write(dir.path().join(TOKEN_FILE), format!("{SECRET}\r\n")).unwrap();
        let read = Token::read(dir.path()).unwrap();
        assert_eq!(read.expose(), SECRET, "trimmed");
        assert!(!format!("{read:?}").contains("secret"), "{read:?}");
        std::fs::write(dir.path().join(TOKEN_FILE), format!("\u{feff}{SECRET}\n")).unwrap();
        let marked = Token::read(dir.path()).unwrap();
        assert_eq!(marked.expose(), SECRET, "without the byte order mark");
    }

    #[test]
    fn the_config_copy_is_real_files_without_login_remote_control_or_outer_instructions() {
        let dir = tempdir();
        let user = dir.path().join("user");
        std::fs::create_dir_all(user.join("skills/a")).unwrap();
        std::fs::write(user.join("skills/a/SKILL.md"), "skill").unwrap();
        std::fs::write(user.join("CLAUDE.md"), "@AGENTS.md").unwrap();
        std::fs::write(user.join(".credentials.json"), "login").unwrap();
        std::fs::write(user.join("history.jsonl"), "x").unwrap();
        let settings = json!({
            "theme": "dark",
            "remoteControlAtStartup": true,
            "apiKeyHelper": "key.sh",
            "statusLine": { "type": "command", "command": "node x" },
            "enabledPlugins": { "a@b": true },
            "claudeMdExcludes": ["/own/**"],
            "env": { "ANTHROPIC_API_KEY": "k", "CLAUDE_CODE_OAUTH_TOKEN": "t", "KEPT": "1" },
        });
        std::fs::write(user.join(SETTINGS_FILE), settings.to_string()).unwrap();
        let home = dir.path().join("target/headwork-eval/case");
        std::fs::create_dir_all(home.join(BIN_DIR)).unwrap();
        let binary = dir.path().join("built");
        std::fs::write(&binary, "program").unwrap();
        let live = Live {
            token: token(),
            config: user,
            binary,
        };
        live.prepare(&home).unwrap();
        let claude = home.join("claude");
        assert!(claude.join("skills/a/SKILL.md").is_file(), "skills");
        assert!(claude.join("CLAUDE.md").is_file(), "instructions");
        for left in [".credentials.json", "history.jsonl"] {
            assert!(!claude.join(left).exists(), "{left} is not copied");
        }
        let read = |name: &str| -> Value {
            serde_json::from_str(&std::fs::read_to_string(claude.join(name)).unwrap()).unwrap()
        };
        let made = read(SETTINGS_FILE);
        assert_eq!(made["theme"], "dark", "kept");
        assert_eq!(made["remoteControlAtStartup"], false, "off");
        assert_eq!(made["env"], json!({ "KEPT": "1" }), "no other login");
        for key in DROPPED_SETTINGS {
            assert!(made.get(key).is_none(), "{key} is dropped");
        }
        let excludes = made["claudeMdExcludes"].as_array().unwrap();
        assert_eq!(excludes[0], "/own/**", "the user's stay");
        for folder in home.ancestors().skip(1) {
            for name in ["CLAUDE.md", "CLAUDE.local.md"] {
                let path = crate::ops::slashed(&folder.join(name));
                assert!(excludes.contains(&json!(path)), "{path}: {excludes:?}");
            }
        }
        let inside = crate::ops::slashed(&home.join("CLAUDE.md"));
        assert!(!excludes.contains(&json!(inside)), "the home's own is read");
        assert_eq!(
            read(".claude.json")["hasCompletedOnboarding"],
            true,
            "onboarded"
        );
        assert!(Home::at(Some(home.clone())).unwrap().is_live(), "marked");
        assert_eq!(leaks(&home, &token()), Leaks::default(), "no token");
    }

    #[test]
    fn a_file_holding_the_token_is_found() {
        let dir = tempdir();
        std::fs::create_dir_all(dir.path().join("claude/projects")).unwrap();
        std::fs::write(
            dir.path().join("claude/projects/a.jsonl"),
            format!("x{SECRET}y"),
        )
        .unwrap();
        std::fs::write(dir.path().join("state.db"), "nothing").unwrap();
        let seen = leaks(dir.path(), &token());
        assert_eq!(seen.found.len(), 1, "{seen:?}");
        assert!(seen.found[0].ends_with("a.jsonl"), "{seen:?}");
        assert!(seen.unread.is_empty(), "{seen:?}");
    }

    #[test]
    fn what_cannot_be_read_is_named_and_what_is_gone_is_not() {
        let dir = tempdir();
        for folder in ["locked", "open"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        for file in ["open/denied", "open/gone", "open/fine"] {
            std::fs::write(dir.path().join(file), "nothing").unwrap();
        }
        let disk = Disk {
            list: |folder| {
                if folder.ends_with("locked") {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                list(folder)
            },
            read: |path| {
                if path.ends_with("denied") {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else if path.ends_with("gone") {
                    Err(io::ErrorKind::NotFound.into())
                } else {
                    std::fs::read(path)
                }
            },
        };
        let seen = search(dir.path(), &token(), disk);
        assert!(seen.found.is_empty(), "{seen:?}");
        assert_eq!(seen.unread.len(), 2, "{seen:?}");
        assert!(seen.unread[0].contains("locked ("), "{seen:?}");
        assert!(seen.unread[1].contains("open/denied ("), "{seen:?}");
        let absent = leaks(&dir.path().join("absent"), &token());
        assert_eq!(absent, Leaks::default(), "a home that is gone");
    }
}
