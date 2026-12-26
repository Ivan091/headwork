//! The command line headwork starts `claude` with (`headwork_adapters::runtime::ClaudeLaunch`).

use crate::Error;

/// The flags that take one value the fake has no use for.
const IGNORED: [&str; 7] = [
    "--remote-control",
    "--effort",
    "--settings",
    "--tools",
    "--mcp-config",
    "--allowedTools",
    "--plugin-dir",
];

/// The flags that take no value.
const SWITCHES: [&str; 1] = ["--strict-mcp-config"];

/// What the command line says about the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// The session id.
    pub session_id: String,
    /// Whether the session is resumed.
    pub resume: bool,
    /// The session's name.
    pub name: String,
    /// The model alias, when one is given.
    pub model: Option<String>,
    /// The permission mode.
    pub permission_mode: String,
    /// The first prompt.
    pub prompt: String,
}

impl Args {
    /// Reads the arguments, program excluded.
    ///
    /// # Errors
    ///
    /// Fails on a flag headwork does not start `claude` with, and when the session id, the name or the prompt is missing.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, Error> {
        let mut args = args.into_iter();
        let (mut session_id, mut resume, mut name, mut model, mut prompt) =
            (None, false, None, None, None);
        let mut permission_mode = "default".to_owned();
        while let Some(flag) = args.next() {
            if flag == "--" {
                prompt = args.next();
                break;
            }
            if SWITCHES.contains(&flag.as_str()) {
                continue;
            }
            let Some(value) = args.next() else {
                return Err(Error::Argument(flag));
            };
            match flag.as_str() {
                "--session-id" => session_id = Some(value),
                "--resume" => {
                    session_id = Some(value);
                    resume = true;
                }
                "-n" => name = Some(value),
                "--model" => model = Some(value),
                "--permission-mode" => permission_mode = value,
                other if IGNORED.contains(&other) => {}
                _ => return Err(Error::Argument(flag)),
            }
        }
        if let Some(extra) = args.next() {
            return Err(Error::Argument(extra));
        }
        Ok(Self {
            session_id: session_id.ok_or(Error::Missing("session id"))?,
            resume,
            name: name.ok_or(Error::Missing("session name"))?,
            model,
            permission_mode,
            prompt: prompt.ok_or(Error::Missing("prompt"))?,
        })
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use super::*;
    use headwork_adapters::runtime::ClaudeLaunch;
    use headwork_core::{Effort, Model, PermissionMode};

    #[test]
    fn every_argv_headwork_builds_is_read() {
        for resume in [false, true] {
            let built = ClaudeLaunch {
                session_id: "id-1",
                resume,
                name: "thing",
                remote_control: true,
                model: Some(Model::Sonnet),
                effort: Some(Effort::Medium),
                permission_mode: PermissionMode::Auto,
                plugin_dir: Some("plugin"),
                settings: Some("settings.json"),
                prompt: "do it",
            }
            .argv_with(&[
                "--strict-mcp-config".to_owned(),
                "--tools".to_owned(),
                "Read".to_owned(),
            ]);
            let args = Args::parse(built.into_iter().skip(1)).unwrap();
            assert_eq!(
                args,
                Args {
                    session_id: "id-1".to_owned(),
                    resume,
                    name: "thing".to_owned(),
                    model: Some("sonnet".to_owned()),
                    permission_mode: "auto".to_owned(),
                    prompt: "do it".to_owned(),
                },
                "resume {resume}"
            );
        }
    }

    #[test]
    fn an_unknown_flag_and_a_missing_part_are_refused() {
        for argv in [
            &["--print", "x", "--session-id", "i", "-n", "n", "--", "p"][..],
            &["--session-id", "i", "--", "p"],
            &["--session-id", "i", "-n", "n"],
            &["-n", "n", "--", "p"],
            &["--session-id", "i", "-n", "n", "--", "p", "more"],
        ] {
            let parsed = Args::parse(argv.iter().map(|&arg| arg.to_owned()));
            assert!(parsed.is_err(), "{argv:?}: {parsed:?}");
        }
    }
}
