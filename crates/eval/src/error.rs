//! Why a script could not be played.

use std::path::PathBuf;

/// A failure of the fake claude.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A command line `claude` is not started with.
    #[error("unexpected argument `{0}`")]
    Argument(String),
    /// A part of the command line that is missing.
    #[error("the command line has no {0}")]
    Missing(&'static str),
    /// An environment variable that is not set.
    #[error("{0} is not set")]
    Unset(&'static str),
    /// The home is not an eval home, so nothing may be played in it.
    #[error("{0} is not an eval home")]
    NotEval(PathBuf),
    /// The home holds no script for the session.
    #[error("no script for `{name}` in {folder}")]
    NoScript {
        /// The session's name.
        name: String,
        /// The folder looked in.
        folder: PathBuf,
    },
    /// A script that does not parse.
    #[error("reading the script {path}: {source}")]
    Script {
        /// The script.
        path: PathBuf,
        /// What is wrong with it.
        source: toml::de::Error,
    },
    /// A step that did not go as the script says.
    #[error("step {step}: {why}")]
    Step {
        /// The step's number, from 1.
        step: usize,
        /// What happened.
        why: String,
    },
    /// The MCP server did not answer as one.
    #[error("the MCP server: {0}")]
    Mcp(String),
    /// A file or program could not be used.
    #[error("{what}: {source}")]
    Io {
        /// What was being done.
        what: String,
        /// Why it failed.
        source: std::io::Error,
    },
}

impl Error {
    /// An [`Error::Io`] for `what`.
    pub(crate) fn io(what: impl Into<String>) -> impl FnOnce(std::io::Error) -> Self {
        let what = what.into();
        move |source| Self::Io { what, source }
    }
}
