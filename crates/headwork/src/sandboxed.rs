//! Which commands run over a sandbox home (`docs/operations.md`, "Sandbox homes"): only those that stay inside its store.
//!
//! The home is a sandbox by its path ([`headwork_core::sandbox`]), never by anything inside it, since whoever made it
//! wrote its config and store. Every command and subcommand is classified here by a match with no catch-all, so a new
//! one must be placed on a side before it builds.
//!
//! An eval home ("Eval homes" there) runs those and the lifecycle's own commands ([`runs_over_eval`]); every other command
//! is refused over it too, so a new one stays out until it is let in, and none may name a path outside the home.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use headwork::home::Home;

use super::{
    BacklogAction, BacklogArgs, Command, ConfigAction, DispatchAction, FlowAction, JobAction,
    OutputAction, ReviewAction, RuleAction,
};

/// Refuses `command` when it would run over a sandbox home (`HEADWORK_HOME`, or its own `--home`) and acts outside the
/// store, or over an eval home and is not one of the lifecycle or names a path outside that home.
///
/// # Errors
///
/// Fails when the home is written as a sandbox or eval home but resolves elsewhere ([`Home::at`]), when the home is a
/// sandbox and the command is not one that stays inside the store, or when an eval home refuses it.
pub(crate) fn refuse_over_sandbox(command: &Command) -> Result<()> {
    let flagged = explicit_home(command)
        .map(|root| Home::at(Some(root.clone())))
        .transpose()?;
    let located = Home::locate()?;
    let sandbox = located.is_sandbox() || flagged.as_ref().is_some_and(Home::is_sandbox);
    if !sandbox {
        return refuse_over_eval(command, &located, flagged.as_ref());
    }
    if let Some(name) = outside(command) {
        bail!(
            "`headwork {name}` acts outside the store (panes, processes, worktrees, the git host or files elsewhere), so it \
             does not run over a sandbox home"
        );
    }
    Ok(())
}

/// Refuses `command` over the eval home it runs over: the one `--home` names, else `located`. A command started over an eval
/// home whose `--home` leads to a home of another class is refused as well. Another eval home is fine: a pane inherits its
/// `HEADWORK_HOME` from the terminal session, which two checkouts with an eval home of one name share.
fn refuse_over_eval(command: &Command, located: &Home, flagged: Option<&Home>) -> Result<()> {
    if let Some(other) = flagged.filter(|other| located.is_eval() && !other.is_eval()) {
        bail!(
            "`--home {}` leads out of the eval home {}",
            other.root().display(),
            located.root().display()
        );
    }
    let home = flagged.unwrap_or(located);
    if !home.is_eval() {
        return Ok(());
    }
    if let Some(name) = outside(command).filter(|_| !runs_over_eval(command)) {
        bail!(
            "`headwork {name}` is not part of the lifecycle an eval home runs, so it does not run over {}",
            home.root().display()
        );
    }
    if let Some(path) = named_paths(command)
        .into_iter()
        .find(|path| !home.contains(path))
    {
        bail!(
            "{} lies outside the eval home {}: a command over an eval home names only paths inside it",
            path.display(),
            home.root().display()
        );
    }
    Ok(())
}

/// Whether an eval home runs `command` although it acts outside the store: the lifecycle of its own tasks, with the
/// commands headwork starts by itself on the way (`finish`, `self-exit`, `exited`). Pure.
///
/// The MCP tools an eval home runs are [`headwork::ops::sandbox::EVAL_TOOLS`]; a test holds the two to each other.
#[must_use]
const fn runs_over_eval(command: &Command) -> bool {
    matches!(
        command,
        Command::Spawn(_)
            | Command::Launch { .. }
            | Command::Hook { .. }
            | Command::Mcp { .. }
            | Command::McpMissing
            | Command::Close { .. }
            | Command::Answer { .. }
            | Command::Reap { .. }
            | Command::Wait(_)
            | Command::Finish { .. }
            | Command::SelfExit { .. }
            | Command::Exited { .. }
            | Command::Backlog(BacklogArgs {
                action: Some(BacklogAction::Start { .. }),
                ..
            })
    )
}

/// The files and folders the arguments of `command` name, for the commands an eval home runs.
fn named_paths(command: &Command) -> Vec<&Path> {
    let mut paths: Vec<&Path> = Vec::new();
    if let Command::Spawn(args) = command {
        paths.push(&args.brief);
    }
    if let Command::Snapshot { out, .. } = command {
        paths.extend(out.as_deref());
    }
    if let Command::Rule {
        action: RuleAction::Test { cwd, .. },
    } = command
    {
        paths.extend(cwd.as_deref());
    }
    if let Command::Backlog(args) = command {
        if let Some(BacklogAction::Add { brief_file, .. }) = &args.action {
            paths.extend(brief_file.as_deref());
        }
        if let Some(BacklogAction::Output {
            action: OutputAction::Add {
                body_file, path, ..
            },
        }) = &args.action
        {
            paths.extend(body_file.as_deref());
            paths.extend(path.as_deref().map(Path::new));
        }
    }
    paths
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
        | Command::Start { home, .. }
        | Command::Control {
            home, action: None, ..
        }
        | Command::Control {
            action:
                Some(
                    super::ControlAction::Restart { home, .. }
                    | super::ControlAction::List { home, .. }
                    | super::ControlAction::Focus { home, .. },
                ),
            ..
        }
        | Command::Launch { home, .. } => home.as_ref(),
        Command::Board { .. }
        | Command::Status { .. }
        | Command::Limit { .. }
        | Command::Log { .. }
        | Command::Spawn(_)
        | Command::Comment { .. }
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
        | Command::Release { .. }
        | Command::Flow { .. }
        | Command::Migrate { .. }
        | Command::Backlog(_)
        | Command::Config { .. }
        | Command::Project { .. }
        | Command::Gate { .. }
        | Command::Sidebar { .. }
        | Command::Wait(_)
        | Command::ReleaseNotes { .. }
        | Command::Restore { .. }
        | Command::Doctor { .. }
        | Command::Clean { .. }
        | Command::Reap { .. }
        | Command::ShadowReport { .. }
        | Command::Usage { .. }
        | Command::Numbers { .. }
        | Command::Rule { .. }
        | Command::Dev { .. }
        | Command::Eval { .. } => None,
    }
}

/// The name of `command` when it acts outside the store, so it does not run over a sandbox home; `None` for one that
/// stays inside it. Pure.
///
/// Allowed: reading the store (`board`, `status`, `log`, `digest`, `snapshot`, `recap`, `jobs`, `review show`,
/// `shadow-report`, `usage` from what is stored, `restore` listing, `flow check`, `config show` and `reference`, `rule
/// test`), changing it (`backlog` but the subcommands that spawn or ask git), and `dev`. Over a sandbox home those run on
/// the fake terminal and git hosts, as the user, with every folder they write to inside the home.
#[must_use]
#[expect(clippy::too_many_lines, reason = "one arm per command")]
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
                | ReviewAction::Yield { .. }
                | ReviewAction::Drop { .. }
                | ReviewAction::End { .. },
        }
        | Command::Restore { copy: None, .. }
        | Command::Usage {
            backfill: false, ..
        }
        | Command::Numbers { .. }
        | Command::Mcp { serve: true }
        | Command::Tick {
            install: false,
            uninstall: false,
            ..
        }
        | Command::Comment { .. }
        | Command::Dev { .. }
        | Command::Eval { .. }
        | Command::Control {
            action: Some(super::ControlAction::List { .. }),
            ..
        } => None,
        Command::Backlog(args) => backlog_outside(args),
        Command::Config { action } => match action {
            ConfigAction::Show { .. } | ConfigAction::Reference => None,
            ConfigAction::Check { .. } => Some("config check"),
        },
        Command::Project { .. } => Some("project"),
        Command::Sidebar { .. } => Some("sidebar install"),
        Command::Usage { backfill: true, .. } => Some("usage --backfill"),
        Command::Restore { copy: Some(_), .. } => Some("restore <copy>"),
        Command::Job {
            action: JobAction::Hold { .. },
        } => Some("job hold"),
        Command::Job {
            action: JobAction::Start { .. },
        } => Some("job start"),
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
        Command::Release { .. } => Some("release"),
        Command::Migrate { .. } => Some("migrate"),
        Command::Gate { .. } => Some("gate"),
        Command::Wait(_) => Some("wait"),
        Command::ReleaseNotes { .. } => Some("release-notes"),
        Command::Doctor { .. } => Some("doctor"),
        Command::Console { .. } => Some("console"),
        Command::Desk { .. } => Some("desk"),
        Command::Control { .. } => Some("control"),
        Command::Start { .. } => Some("start"),
        Command::Clean { .. } => Some("clean"),
        Command::Reap { .. } => Some("reap"),
        Command::Launch { .. } => Some("launch"),
    }
}

/// [`outside`] of a `backlog` subcommand: the ones that spawn a task (`start`, `unblock`, `analyze`, `retry`), ask git
/// in a project's checkout act outside the store.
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
        | BacklogAction::Reopen { .. }
        | BacklogAction::Edit { .. } => None,
        BacklogAction::Start { .. } => Some("backlog start"),
        BacklogAction::Unblock { .. } => Some("backlog unblock"),
        BacklogAction::Analyze { .. } => Some("backlog analyze"),
        BacklogAction::StartDeps { .. } => Some("backlog start-deps"),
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

    use super::{named_paths, outside, runs_over_eval};
    use crate::Cli;

    fn verdict(args: &str) -> Option<&'static str> {
        let cli = Cli::try_parse_from(std::iter::once("headwork").chain(args.split_whitespace()))
            .unwrap();
        outside(&cli.command)
    }

    #[test]
    fn an_eval_home_runs_the_lifecycle_and_refuses_the_rest() {
        let table = [
            ("board", true),
            ("backlog add demo text", true),
            ("backlog start 1", true),
            ("spawn demo x brief.md", true),
            ("launch --task 1 --session s", true),
            ("hook stop", true),
            ("mcp", true),
            ("mcp --serve", true),
            ("mcp-missing", true),
            ("tick", true),
            ("close demo-x", true),
            ("answer 1 1", true),
            ("reap", true),
            ("finish --task 1 --wait-pid 2", true),
            ("self-exit --task 1 --session s --after 2", true),
            ("exited --session s --launcher-pid 2", true),
            ("tick --install", false),
            ("tick --uninstall", false),
            ("install", false),
            ("update", false),
            ("release --dry-run", false),
            ("migrate list", false),
            ("gate status", false),
            ("doctor", false),
            ("clean --dry-run", false),
            ("park", false),
            ("resume", false),
            ("restart", false),
            ("wait --job 1", true),
            ("job forget 1 --reason r", false),
            ("backlog analyze 1", false),
            ("restore state-2026-12-01.db", false),
        ];
        for (args, runs) in table {
            let cli =
                Cli::try_parse_from(std::iter::once("headwork").chain(args.split_whitespace()))
                    .unwrap();
            let allowed = outside(&cli.command).is_none() || runs_over_eval(&cli.command);
            assert_eq!(allowed, runs, "headwork {args}");
        }
    }

    #[test]
    fn a_command_and_its_tool_run_over_an_eval_home_alike() {
        let pairs = [
            ("board", "board"),
            ("log", "log"),
            ("digest", "digest"),
            ("snapshot", "snapshot"),
            ("backlog add demo text", "backlog_add"),
            ("backlog start 1", "backlog_start"),
            ("backlog analyze 1", "backlog_analyze"),
            ("backlog unblock 1", "backlog_unblock"),
            ("backlog unblock 1", "item_unblock"),
            ("backlog retry 1", "backlog_retry"),
            ("backlog cancel 1", "backlog_cancel"),
            ("spawn demo x brief.md", "part_spawn"),
            ("close demo-x", "task_close"),
            ("answer 1 1", "answer"),
            ("reap", "reap"),
            ("clean", "clean"),
            ("queue", "queue"),
            ("job forget 1 --reason r", "job_forget"),
            ("migrate list", "migrate_list"),
            ("update", "update"),
            ("release", "release"),
            ("desk", "desk_open"),
            ("console", "console_open"),
            ("control restart", "control_restart"),
        ];
        for (args, tool) in pairs {
            let cli =
                Cli::try_parse_from(std::iter::once("headwork").chain(args.split_whitespace()))
                    .unwrap();
            let runs = outside(&cli.command).is_none() || runs_over_eval(&cli.command);
            assert_eq!(
                headwork::ops::sandbox::EVAL_TOOLS.contains(&tool),
                runs,
                "`headwork {args}` and the tool `{tool}`"
            );
        }
    }

    #[test]
    fn every_path_an_argument_names_is_found() {
        let table: [(&str, &[&str]); 6] = [
            ("spawn demo x brief.md", &["brief.md"]),
            ("snapshot --out o.md", &["o.md"]),
            ("rule test ls --cwd here", &["here"]),
            ("backlog add demo text --brief-file b.md", &["b.md"]),
            (
                "backlog output add 1 --kind note --title t --body-file f.md --path p.md",
                &["f.md", "p.md"],
            ),
            ("board", &[]),
        ];
        for (args, expected) in table {
            let cli =
                Cli::try_parse_from(std::iter::once("headwork").chain(args.split_whitespace()))
                    .unwrap();
            let found: Vec<&str> = named_paths(&cli.command)
                .iter()
                .filter_map(|path| path.to_str())
                .collect();
            assert_eq!(found, expected, "headwork {args}");
        }
    }

    #[test]
    fn commands_that_stay_inside_the_store_run_and_the_rest_are_refused() {
        let table = [
            ("board", None),
            ("board --json", None),
            ("status", None),
            ("log", None),
            ("digest", None),
            ("recap demo-app-search", None),
            ("jobs", None),
            ("shadow-report", None),
            ("usage", None),
            ("usage --no-read", None),
            ("usage --backfill", Some("usage --backfill")),
            ("review show 1", None),
            ("restore", None),
            ("restore state-2026-12-01.db", Some("restore <copy>")),
            ("flow check", None),
            ("config show", None),
            ("config reference", None),
            ("config check", Some("config check")),
            ("rule test ls", None),
            ("dev init demo", None),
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
            ("backlog reopen 1", None),
            ("backlog edit 1 --title t", None),
            ("backlog start 1", Some("backlog start")),
            ("backlog unblock 1", Some("backlog unblock")),
            ("backlog analyze 1", Some("backlog analyze")),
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
            ("release --dry-run", Some("release")),
            ("migrate list", Some("migrate")),
            ("migrate check", Some("migrate")),
            ("gate status", Some("gate")),
            ("wait --job 1", Some("wait")),
            ("release-notes v1", Some("release-notes")),
            ("doctor", Some("doctor")),
            ("clean --dry-run", Some("clean")),
            ("reap --dry-run", Some("reap")),
            ("launch --task 1 --session s", Some("launch")),
        ];
        for (args, expected) in table {
            assert_eq!(verdict(args), expected, "headwork {args}");
        }
    }
}
