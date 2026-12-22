//! The `release` tool: starts `headwork release` detached, on the user's word only
//! (`docs/decisions/2026-12-22-release-on-the-users-word.md`).
//!
//! The desk and the console need a newest prompt the user typed; a worker of `[update] project` needs an answered `Allow`
//! ask of its own that names `headwork release`, one answer per release. Reviewers, explorers and parts never have it.

use anyhow::{Result, bail};
use headwork_core::guard::ALLOW_HEADER;
use headwork_core::release::COMMAND;
use headwork_core::{Config, Role};
use headwork_store::Task;
use serde_json::Value;

use super::mcp::Server;
use super::update::Detached;
use super::{explore, release};

/// The tool's name.
pub(super) const RELEASE_TOOL: &str = "release";

/// Whether a worker on `task` may have the tool at all.
pub(super) fn may_release(config: &Config, task: &Task) -> bool {
    *task.project() == config.update.project
        && config.update_repo().is_some()
        && !task.shape.is_part()
        && !explore::is_explorer(task)
        && task.kind != headwork_core::config::REVIEW_KIND
}

impl Server<'_> {
    /// Checks whose word the call runs on and starts the release.
    pub(super) fn release(&self, session: &str, role: Role, args: &Value) -> Result<String> {
        super::sandbox::refuse_outside(self.env.home, "the `release` tool")?;
        let update = match args.get("update") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(update)) => *update,
            Some(_) => bail!("`update` is true or false"),
        };
        if self.env.config.update_repo().is_none() {
            bail!("[update] project is not configured with an allowed_repos entry to release");
        }
        let task = match role {
            Role::Desk | Role::Console => {
                if !self.store.newest_prompt_typed(session)? {
                    bail!(
                        "a release needs the user's own words, and the newest prompt here was not typed by them: let the user \
                         ask for the release in this pane"
                    );
                }
                None
            }
            Role::Worker => {
                let task = self.view().own_task(session)?;
                if !may_release(self.env.config, &task) {
                    bail!(
                        "`{RELEASE_TOOL}` is for tasks of `{}` that are no part, review or exploration",
                        self.env.config.update.project
                    );
                }
                if !self.store.release_allowed(task.id)? {
                    bail!(
                        "a release needs the user's go, one for each release: ask with an `AskUserQuestion` headed \
                         `{ALLOW_HEADER}` that names `{COMMAND}` in backticks and offers an option starting with `Allow`"
                    );
                }
                Some(task.id)
            }
        };
        if release::is_running(self.env.home)? {
            bail!("a release is already running on this machine; `headwork log` shows how it goes");
        }
        let detached = Detached {
            home: self.env.home,
            exe: self.env.exe,
        };
        let started = release::start(
            self.store,
            &detached,
            self.identity.actor(),
            task,
            session,
            update,
        )?;
        let after = if update {
            ", then updates this machine"
        } else {
            ""
        };
        Ok(format!(
            "headwork release started (pid {}): it waits for a green gate, releases master's newest commit{after}; the user is \
             notified of the result, and the log shows it (`release-published`, `release-failed` or `release-refused`)",
            started.pid
        ))
    }
}
