//! Which commands run over a sandbox home (`docs/operations.md`, "Sandbox homes"): only those that stay inside its store.
//!
//! The home is a sandbox by its path ([`headwork_core::sandbox`]), never by anything inside it, since whoever made it
//! wrote its config and store. Every command and subcommand is classified here by a match with no catch-all, so a new
//! one must be placed on a side before it builds.

use std::path::PathBuf;

use anyhow::{Result, bail};
use headwork::home::Home;

use super::{
    BacklogAction, BacklogArgs, Command, ConfigAction, DispatchAction, FlowAction, JobAction,
    OutputAction, ReviewAction, RuleAction,
};

/// Refuses `command` when it would run over a sandbox home (`HEADWORK_HOME`, or its own `--home`) and acts outside the
/// store.
///
/// # Errors
///
/// Fails when the home is written as a sandbox home but resolves elsewhere ([`Home::at`]), or when the home is a sandbox
/// and the command is not one that stays inside the store.
pub(crate) fn refuse_over_sandbox(command: &Command) -> Result<()> {
    let flagged = explicit_home(command)
        .map(|root| Home::at(Some(root.clone())))
        .transpose()?;
    let sandbox = Home::locate()?.is_sandbox() || flagged.is_some_and(|home| home.is_sandbox());
    if !sandbox {
        return Ok(());
    }
    if let Some(name) = outside(command) {
        bail!(
            "`headwork {name}` acts outside the store (panes, processes, worktrees, the git host or files elsewhere), so it \
             does not run over a sandbox home"
        );
    }
    Ok(())
}

/// The `--home` a command names, which it runs over instead of `HEADWORK_HOME`.
const fn explicit_home(command: &Command) -> Option<&PathBuf> {
    match command {
        Command::Park { home, .. }
        | Command::Restart { home, .. }
        | Command::Resume { home, .. }
        | Command::Finish { home, .. }
        | Command::SelfExit { home, .. }
        | Command::Exited { home, .. }
        | Command::Console { home, .. }
        | Command::Desk { home, .. }
        | Command::Launch { home, .. } => home.as_ref(),
        Command::Board { .. }
        | Command::Status { .. }
        | Command::Limit { .. }
        | Command::Graph { .. }
        | Command::Log { .. }
        | Command::Spawn(_)
        | Command::Queue { .. }
        | Command::Dispatch { .. }
        | Command::Close { .. }
        | Command::Answer { .. }
        | Command::Tick { .. }
        | Command::Jobs { .. }
        | Command::Job { .. }
        | Command::Retitle { .. }
        | Command::Digest { .. }
        | Command::Snapshot { .. }
        | Command::Read { .. }
        | Command::Unread { .. }
        | Command::Review { .. }
        | Command::Recap { .. }
        | Command::Report { .. }
        | Command::Hook { .. }
        | Command::McpMissing
        | Command::Mcp { .. }
        | Command::Install { .. }
        | Command::Update { .. }
        | Command::Flow { .. }
        | Command::Migrate { .. }
        | Command::Backlog(_)
        | Command::Config { .. }
        | Command::Dash { .. }
        | Command::Gate { .. }
        | Command::Wait(_)
        | Command::ReleaseNotes { .. }
        | Command::Restore { .. }
        | Command::Doctor { .. }
        | Command::Clean { .. }
        | Command::Reap { .. }
        | Command::Leftovers { .. }
        | Command::ShadowReport { .. }
        | Command::Usage { .. }
        | Command::Rule { .. }
        | Command::Dev { .. } => None,
    }
}

/// The name of `command` when it acts outside the store, so it does not run over a sandbox home; `None` for one that
/// stays inside it. Pure.
///
/// Allowed: reading the store (`board`, `status`, `graph`, `log`, `digest`, `snapshot`, `recap`, `jobs`, `review show`,
/// `shadow-report`, `usage` from what is stored, `restore` listing, `flow check`, `config show` and `reference`, `rule
/// test`), changing it (`backlog` but the subcommands that spawn or ask git, `review reopen`), the
/// dashboard off the default port without `--open` or `--takeover`, and `dev`. Over a sandbox home those run on the fake
/// terminal and git hosts, as the user, with every folder they write to inside the home.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "one arm per command, so a new command does not build until it is placed"
)]
pub(crate) const fn outside(command: &Command) -> Option<&'static str> {
    match command {
        Command::Dispatch {
            action: Some(DispatchAction::Resume),
            ..
        } => Some("dispatch resume"),
        Command::Dispatch { .. }
        | Command::Board { .. }
        | Command::Status { .. }
        | Command::Limit { .. }
        | Command::Graph { .. }
        | Command::Log { .. }
        | Command::Jobs { .. }
        | Command::Digest { .. }
        | Command::Snapshot { .. }
        | Command::Read { .. }
        | Command::Unread { .. }
        | Command::Recap { .. }
        | Command::Report { .. }
        | Command::ShadowReport { .. }
        | Command::Flow {
            action: FlowAction::Check { .. },
        }
        | Command::Rule {
            action: RuleAction::Test { .. },
        }
        | Command::Review {
            action:
                ReviewAction::Show { .. }
                | ReviewAction::Reopen { .. }
                | ReviewAction::Drop { .. }
                | ReviewAction::End { .. },
        }
        | Command::Restore { copy: None, .. }
        | Command::Usage {
            backfill: false, ..
        }
        | Command::Mcp { serve: true }
        | Command::Tick {
            install: false,
            uninstall: false,
            ..
        }
        | Command::Dev { .. } => None,
        Command::Backlog(args) => backlog_outside(args),
        Command::Config { action } => match action {
            ConfigAction::Show { .. } | ConfigAction::Reference => None,
            ConfigAction::Check { .. } => Some("config check"),
        },
        Command::Dash {
            port,
            open,
            takeover,
            ..
        } => {
            if *port == headwork::ops::dash::DEFAULT_PORT {
                Some("dash on the default port (give --port)")
            } else if *open {
                Some("dash --open")
            } else if *takeover {
                Some("dash --takeover")
            } else {
                None
            }
        }
        Command::Usage { backfill: true, .. } => Some("usage --backfill"),
        Command::Restore { copy: Some(_), .. } => Some("restore <copy>"),
        Command::Job {
            action: JobAction::Forget { .. },
        } => Some("job forget"),
        Command::Spawn(_) => Some("spawn"),
        Command::Queue { .. } => Some("queue"),
        Command::Close { .. } => Some("close"),
        Command::Answer { .. } => Some("answer"),
        Command::Tick { install: true, .. } => Some("tick --install"),
        Command::Tick {
            uninstall: true, ..
        } => Some("tick --uninstall"),
        Command::Park { .. } => Some("park"),
        Command::Restart { .. } => Some("restart"),
        Command::Resume { .. } => Some("resume"),
        Command::Retitle { .. } => Some("retitle"),
        Command::Finish { .. } => Some("finish"),
        Command::SelfExit { .. } => Some("self-exit"),
        Command::Hook { .. } => Some("hook"),
        Command::McpMissing => Some("mcp-missing"),
        Command::Mcp { serve: false } => Some("mcp"),
        Command::Exited { .. } => Some("exited"),
        Command::Install { .. } => Some("install"),
        Command::Update { .. } => Some("update"),
        Command::Migrate { .. } => Some("migrate"),
        Command::Gate { .. } => Some("gate"),
        Command::Wait(_) => Some("wait"),
        Command::ReleaseNotes { .. } => Some("release-notes"),
        Command::Doctor { .. } => Some("doctor"),
        Command::Console { .. } => Some("console"),
        Command::Desk { .. } => Some("desk"),
        Command::Clean { .. } => Some("clean"),
        Command::Reap { .. } => Some("reap"),
        Command::Leftovers { .. } => Some("leftovers"),
        Command::Launch { .. } => Some("launch"),
    }
}

/// [`outside`] of a `backlog` subcommand: the ones that spawn a task (`start`, `unblock`, `analyze`, `groom`, `retry`), ask git
/// in a project's checkout or read or write a file the caller names (`import --file`, `export --file`)
/// act outside the store.
const fn backlog_outside(args: &BacklogArgs) -> Option<&'static str> {
    let Some(action) = &args.action else {
        return None;
    };
    match action {
        BacklogAction::List(_)
        | BacklogAction::Show { .. }
        | BacklogAction::Output {
            action:
                OutputAction::List { .. } | OutputAction::Add { .. } | OutputAction::Backfill { .. },
        }
        | BacklogAction::Add { .. }
        | BacklogAction::Depend { .. }
        | BacklogAction::Undepend { .. }
        | BacklogAction::Relate { .. }
        | BacklogAction::Done { .. }
        | BacklogAction::Later { .. }
        | BacklogAction::Cancel { .. }
        | BacklogAction::Block { .. }
        | BacklogAction::Refine { .. }
        | BacklogAction::Reopen { .. }
        | BacklogAction::Edit { .. }
        | BacklogAction::Import { file: None, .. }
        | BacklogAction::Export { file: None, .. } => None,
        BacklogAction::Import { file: Some(_), .. } => Some("backlog import --file"),
        BacklogAction::Export { file: Some(_), .. } => Some("backlog export --file"),
        BacklogAction::Start { .. } => Some("backlog start"),
        BacklogAction::Unblock { .. } => Some("backlog unblock"),
        BacklogAction::Analyze { .. } => Some("backlog analyze"),
        BacklogAction::StartDeps { .. } => Some("backlog start-deps"),
        BacklogAction::Groom { .. } => Some("backlog groom"),
        BacklogAction::Retry { .. } => Some("backlog retry"),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on a bad argument list"
    )]

    use clap::Parser as _;

    use super::outside;
    use crate::Cli;

    fn verdict(args: &str) -> Option<&'static str> {
        let cli = Cli::try_parse_from(std::iter::once("headwork").chain(args.split_whitespace()))
            .unwrap();
        outside(&cli.command)
    }

    #[test]
    fn commands_that_stay_inside_the_store_run_and_the_rest_are_refused() {
        let table = [
            ("board", None),
            ("board --json", None),
            ("status", None),
            ("graph --json", None),
            ("log", None),
            ("digest", None),
            ("recap demo-app-search", None),
            ("jobs", None),
            ("shadow-report", None),
            ("usage", None),
            ("usage --no-read", None),
            ("usage --backfill", Some("usage --backfill")),
            ("review show 1", None),
            ("review reopen 1 2", None),
            ("restore", None),
            ("restore state-2026-12-01.db", Some("restore <copy>")),
            ("flow check", None),
            ("config show", None),
            ("config reference", None),
            ("config check", Some("config check")),
            ("rule test ls", None),
            ("dev init demo", None),
            ("dash --port 8799", None),
            ("dash --port 8799 --rotate-token", None),
            ("dash", Some("dash on the default port (give --port)")),
            ("dash --port 8799 --open", Some("dash --open")),
            ("dash --port 8799 --takeover", Some("dash --takeover")),
            ("backlog", None),
            ("backlog list --json", None),
            ("backlog show 1", None),
            ("backlog output list 1", None),
            ("backlog output add 1 --kind note --title t --body b", None),
            ("backlog output backfill", None),
            ("backlog add demo-app text", None),
            ("backlog depend 2 --on 1", None),
            ("backlog undepend 2 --on 1", None),
            ("backlog relate 2 --see-also 1", None),
            ("backlog done 1", None),
            ("backlog later 1", None),
            ("backlog cancel 1", None),
            ("backlog block 1 --reason event --note n", None),
            ("backlog refine", None),
            ("backlog reopen 1", None),
            ("backlog edit 1 --title t", None),
            ("backlog import", None),
            ("backlog export", None),
            ("backlog import --file x.md", Some("backlog import --file")),
            ("backlog export --file x.md", Some("backlog export --file")),
            ("backlog start 1", Some("backlog start")),
            ("backlog unblock 1", Some("backlog unblock")),
            ("backlog analyze 1", Some("backlog analyze")),
            ("backlog groom --project demo", Some("backlog groom")),
            ("backlog retry 1", Some("backlog retry")),
            ("job forget 1 --reason r", Some("job forget")),
            ("spawn demo-app x brief.md", Some("spawn")),
            ("queue", Some("queue")),
            ("close demo-app-search", Some("close")),
            ("answer 1 1", Some("answer")),
            ("tick", None),
            ("tick --json", None),
            ("tick --install", Some("tick --install")),
            ("tick --uninstall", Some("tick --uninstall")),
            ("park", Some("park")),
            ("restart", Some("restart")),
            ("resume", Some("resume")),
            ("retitle", Some("retitle")),
            ("finish --task 1 --wait-pid 2", Some("finish")),
            (
                "self-exit --task 1 --session s --after 2",
                Some("self-exit"),
            ),
            ("hook stop", Some("hook")),
            ("mcp-missing", Some("mcp-missing")),
            ("mcp", Some("mcp")),
            ("mcp --serve", None),
            ("exited --session s --launcher-pid 2", Some("exited")),
            ("install", Some("install")),
            ("update", Some("update")),
            ("migrate list", Some("migrate")),
            ("migrate check", Some("migrate")),
            ("gate status", Some("gate")),
            ("wait --job 1", Some("wait")),
            ("release-notes v1", Some("release-notes")),
            ("doctor", Some("doctor")),
            ("clean --dry-run", Some("clean")),
            ("reap --dry-run", Some("reap")),
            ("leftovers", Some("leftovers")),
            ("launch --task 1", Some("launch")),
        ];
        for (args, expected) in table {
            assert_eq!(verdict(args), expected, "headwork {args}");
        }
    }
}
