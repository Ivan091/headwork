//! The desk's rules (`desk-edit`, `desk-git`, `desk-build`, `desk-delivery`, `desk-admin`).
//!
//! The desk is the general session the user opens for work across the projects and the machine (`headwork desk`). It
//! owns no project code: Edit and Write inside a configured project's main checkout or a task or helper worktree are
//! refused, as is headwork's own store, so a project change becomes a backlog item.
//! A git write, a build or gate, or a delivery script is refused in a project's folders, and headwork changes only
//! through the MCP tools, never the admin CLI. Everything else (the scratchpad, the machine, `config.toml`, files outside
//! the projects) is open, and git reads are open everywhere.
//!
//! While the newest prompt is one the user typed ([`Scope::typed_prompt`]) two machine commands open: a plain
//! `git pull --ff-only` in a project's main checkout, and `headwork migrate apply` and `mark`
//! (`docs/decisions/2026-12-23-desk-machine-commands.md`).

use super::shell::SimpleCommand;
use super::{
    BUILD_TOOLS, DELIVERY_SKILLS, Decision, GuardPath, Scope, check_paid, console, git_folder,
    git_subcommand, headwork_args, heavy, is_git_write, is_wait_merge,
};
use crate::RuleId;

fn in_project(scope: &Scope, folder: Option<&GuardPath>) -> bool {
    folder.is_none_or(|folder| scope.projects.iter().any(|root| folder.is_within(root)))
}

/// Whether a command is `headwork migrate apply` or `headwork migrate mark`.
fn is_migrate_run(command: &SimpleCommand) -> bool {
    headwork_args(command).is_some_and(|args| {
        let mut words = args.iter().filter(|arg| !arg.starts_with('-'));
        words.next().is_some_and(|word| word == "migrate")
            && words
                .next()
                .is_some_and(|word| matches!(word.as_str(), "apply" | "mark"))
    })
}

/// `headwork migrate apply` and `mark` run on the user's typed word, by the installed binary only: `cargo run` builds.
fn check_migrate(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    let installed = command.program_name() != "cargo";
    if scope.typed_prompt && installed {
        return None;
    }
    Some(Decision::deny(
        RuleId::DeskAdmin,
        "the desk runs the installed `headwork migrate apply` and `mark` only when the user asks for it: let them type \
         the request in this pane, then run it",
    ))
}

/// A headwork CLI command the desk leaves to the user or to its tools; `migrate apply` and `mark` as [`check_migrate`]
/// says.
pub(super) fn check_admin(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    let refused = console::check_admin_as(command, RuleId::DeskAdmin, "desk")?;
    if is_migrate_run(command) {
        check_migrate(scope, command)
    } else {
        Some(refused)
    }
}

/// Whether the arguments of `git` are exactly `[-C <dir>] pull --ff-only [-q|--quiet] [origin [<default branch>]]`, options
/// and operands of the pull in any order.
fn is_plain_pull(scope: &Scope, args: &[String]) -> bool {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (["-C", _, "pull", rest @ ..] | ["pull", rest @ ..]) = words.as_slice() else {
        return false;
    };
    let (options, operands): (Vec<&str>, Vec<&str>) =
        rest.iter().partition(|word| word.starts_with('-'));
    let source = match operands.as_slice() {
        [] | ["origin"] => true,
        ["origin", branch] => scope.default_branches.iter().any(|name| name == branch),
        _ => false,
    };
    source
        && options.contains(&"--ff-only")
        && options
            .iter()
            .all(|option| matches!(*option, "--ff-only" | "-q" | "--quiet"))
}

/// Decides a `git pull` in a project's folder: open on the user's typed word, in its plain form, at the root of a main
/// checkout, with an environment neither the command nor its line (`steady`) changes.
fn check_pull(
    scope: &Scope,
    command: &SimpleCommand,
    folder: Option<&GuardPath>,
    steady: bool,
) -> Decision {
    let plain = steady
        && command.changed_env().is_empty()
        && is_plain_pull(scope, command.args())
        && folder.is_some_and(|folder| scope.main_checkouts.contains(folder));
    if !plain {
        return Decision::deny(
            RuleId::DeskGit,
            "the desk pulls in a project only as `git -C <main checkout> pull --ff-only`, optionally with `origin` and the \
             default branch, no other option or variable, and never in a worktree; when the user asked for the pull, run \
             that form as a line of its own",
        );
    }
    if !scope.typed_prompt {
        return Decision::deny(
            RuleId::DeskGit,
            "the desk runs `git pull --ff-only` in a main checkout only when the user asks for it: let them type the \
             request in this pane, then run it",
        );
    }
    Decision::Allow
}

/// Decides one simple command of the desk's line, run in `cwd` (`None` when a folder change made it unknown). `steady` says
/// that no command of the line changes the environment the others run in.
pub(super) fn check_command(
    scope: &Scope,
    command: &SimpleCommand,
    cwd: Option<&str>,
    steady: bool,
) -> Decision {
    let cwd = cwd.filter(|_| !command.starts_elsewhere());
    if let Some(decision) = check_paid(scope, command) {
        return decision;
    }
    if let Some(decision) = check_admin(scope, command) {
        return decision;
    }
    let name = command.program_name();
    let folder =
        git_folder(scope, command, cwd).filter(|folder| !folder.as_str().contains(['$', '`']));
    if name == "git"
        && let Some((sub, args)) = git_subcommand(command)
        && is_git_write(&sub, &args)
        && in_project(scope, folder.as_ref())
    {
        if sub == "pull" {
            return check_pull(scope, command, folder.as_ref(), steady);
        }
        return Decision::deny(
            RuleId::DeskGit,
            format!(
                "the desk owns no project code: `git {sub}` in a project repository belongs in a task; add a backlog \
                 item with `backlog_add` and a `brief`"
            ),
        );
    }
    let here = cwd.map(|cwd| scope.places.resolve(&scope.cwd, cwd));
    if name == "gh" && in_project(scope, here.as_ref()) {
        let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
        if let ["pr", verb @ ("merge" | "create"), ..] = args.as_slice() {
            return Decision::deny(
                RuleId::DeskGit,
                format!("the desk owns no project code: `gh pr {verb}` belongs in a task"),
            );
        }
    }
    if is_wait_merge(command) && in_project(scope, here.as_ref()) {
        return Decision::deny(
            RuleId::DeskGit,
            "the desk owns no project code: `headwork wait --merge` merges, which belongs in a task",
        );
    }
    let builds = BUILD_TOOLS.contains(&name.as_str())
        || heavy::check_heavy(command).is_some()
        || is_gate_run(command);
    if builds && in_project(scope, here.as_ref()) {
        return Decision::deny(
            RuleId::DeskBuild,
            format!(
                "the desk owns no project code: `{name}` builds and checks in a project belong in a task, so the desk \
                 never races a worker for `target/`"
            ),
        );
    }
    if let Some(script) = scope.scripts.iter().find(|script| command.runs(script)) {
        return Decision::deny(
            RuleId::DeskDelivery,
            format!(
                "the desk owns no project code: `{script}` delivers or makes worktrees, which a task does"
            ),
        );
    }
    Decision::Allow
}

fn is_gate_run(command: &SimpleCommand) -> bool {
    headwork_args(command).is_some_and(|args| {
        let mut words = args.iter().filter(|arg| !arg.starts_with('-'));
        words.next().is_some_and(|word| word == "gate")
            && words.next().is_some_and(|word| word == "run")
    })
}

/// The desk edits anywhere but a project's checkouts and headwork's own store and token file.
pub(super) fn check_write(scope: &Scope, tool: &str, path: &str, target: &GuardPath) -> Decision {
    if scope.protected.iter().any(|file| target.is_within(file)) {
        return Decision::deny(
            RuleId::DeskEdit,
            format!(
                "{tool} on {path} is headwork's own store: change it through the headwork tools"
            ),
        );
    }
    if scope.projects.iter().any(|root| target.is_within(root)) {
        return Decision::deny(
            RuleId::DeskEdit,
            format!(
                "the desk owns no project code: {tool} on {path} is inside a project's checkout or a task worktree; \
                 add a backlog item with `backlog_add` and a `brief`, which starts itself, and let a task make the change"
            ),
        );
    }
    Decision::Allow
}

/// The desk uses no delivery skill in a project's folder.
pub(super) fn check_skill(scope: &Scope, base: &str) -> Decision {
    if DELIVERY_SKILLS.contains(&base)
        && in_project(scope, Some(&GuardPath::new(scope.cwd.as_str())))
    {
        return Decision::deny(
            RuleId::DeskGit,
            format!(
                "the desk owns no project code: the `{base}` skill delivers, which a task does"
            ),
        );
    }
    Decision::Allow
}
