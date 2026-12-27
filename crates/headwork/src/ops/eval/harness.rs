//! The headwork under test over one eval home: every command of it is a subprocess of that binary.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::forge::strip_git_variables;
use headwork_adapters::runtime::{ENV_EVAL_TOKEN, ENV_HOME, ENV_ROLE, ENV_SESSION};
use headwork_adapters::timed::{self, Ran};
use serde_json::Value;

use super::live::Token;

/// How long one headwork command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// A binary under test, run from the checkout.
#[derive(Debug, Clone)]
pub(super) struct Harness {
    binary: PathBuf,
    checkout: PathBuf,
    home: Option<PathBuf>,
    token: Option<Token>,
}

impl Harness {
    /// The harness with no home yet, for `eval init` and `--version`.
    pub(super) fn new(binary: &Path, checkout: &Path) -> Self {
        Self {
            binary: binary.to_owned(),
            checkout: checkout.to_owned(),
            home: None,
            token: None,
        }
    }

    /// The same over the eval home `home`.
    pub(super) fn over(&self, home: &Path) -> Self {
        Self {
            home: Some(home.to_owned()),
            ..self.clone()
        }
    }

    /// The same, whose commands over a home hand `token` to the sessions they start.
    pub(super) fn with_token(self, token: Token) -> Self {
        Self {
            token: Some(token),
            ..self
        }
    }

    /// Runs the command and says how it ended.
    pub(super) fn ran(&self, args: &[&str]) -> Result<Ran> {
        timed::run(&mut self.command(args), COMMAND_TIMEOUT)
            .with_context(|| format!("`headwork {}`", args.join(" ")))
    }

    /// The command [`Self::ran`] runs.
    pub(super) fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(&self.checkout)
            .env_remove(ENV_SESSION)
            .env_remove(ENV_ROLE)
            .env_remove(ENV_HOME)
            .env_remove(ENV_EVAL_TOKEN);
        strip_git_variables(&mut command);
        if let Some(home) = &self.home {
            command.env(ENV_HOME, home);
            if let Some(token) = &self.token {
                command.env(ENV_EVAL_TOKEN, token.expose());
            }
        }
        command
    }

    /// What the command printed; fails when it did not succeed.
    pub(super) fn run(&self, args: &[&str]) -> Result<String> {
        let ran = self.ran(args)?;
        if !ran.success() {
            bail!("`headwork {}` failed: {}", args.join(" "), ran.printed());
        }
        Ok(ran.stdout)
    }

    /// The JSON the command printed.
    pub(super) fn json(&self, args: &[&str]) -> Result<Value> {
        let printed = self.run(args)?;
        serde_json::from_str(&printed)
            .with_context(|| format!("`headwork {}` printed no JSON", args.join(" ")))
    }
}
