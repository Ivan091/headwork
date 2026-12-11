//! The desk's rules (`desk-edit`, `desk-git`, `desk-build`, `desk-delivery`, `desk-admin`).
//!
//! The desk is the general session the user opens for work across the projects and the machine (`headwork desk`). It
//! owns no project code: Edit and Write inside a configured project's main checkout or a task or helper worktree are
//! refused, as are headwork's own store and the dashboard's token file, so a project change becomes a backlog item.
//! A git write, a build or gate, or a delivery script is refused in a project's folders, and headwork changes only
//! through the MCP tools, never the admin CLI. Everything else (the scratchpad, the machine, `config.toml`, files outside
//! the projects) is open, and git reads are open everywhere.

use super::shell::SimpleCommand;
use super::{
    BUILD_TOOLS, DELIVERY_SKILLS, Decision, GuardPath, Scope, console, dash_write, git_folder,
    git_subcommand, heavy, is_git_write, user_only,
};
use crate::RuleId;

/// A dashboard write or token read denied under the desk's admin rule, with the reason kept.
pub(super) fn as_admin(decision: Decision) -> Decision {
    match decision {
        Decision::Deny(verdict) => Decision::deny(RuleId::DeskAdmin, verdict.reason),
        other @ (Decision::Allow | Decision::Rewrite(_)) => other,
    }
}

fn in_project(scope: &Scope, folder: Option<&GuardPath>) -> bool {
    folder.is_none_or(|folder| scope.projects.iter().any(|root| folder.is_within(root)))
}

/// Decides one simple command of the desk's Bash line, run in `cwd` (`None` when a `cd` made it unknown).
pub(super) fn check_command(scope: &Scope, command: &SimpleCommand, cwd: Option<&str>) -> Decision {
    if let Some(decision) = user_only(scope, command) {
        return decision;
    }
    if let Some(decision) = console::check_admin_as(command, RuleId::DeskAdmin, "desk") {
        return decision;
    }
    let name = command.program_name();
    let folder = git_folder(scope, command, cwd);
    if name == "git"
        && let Some((sub, args)) = git_subcommand(command)
        && is_git_write(&sub, &args)
        && in_project(scope, folder.as_ref())
    {
        return Decision::deny(
            RuleId::DeskGit,
            format!(
                "the desk owns no project code: `git {sub}` in a project repository belongs in a task; add a backlog \
                 item with `backlog_add`"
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
    super::headwork_args(command).is_some_and(|args| {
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
    if let Some(Decision::Deny(verdict)) = dash_write::check_read(path) {
        return Decision::deny(RuleId::DeskEdit, verdict.reason);
    }
    if scope.projects.iter().any(|root| target.is_within(root)) {
        return Decision::deny(
            RuleId::DeskEdit,
            format!(
                "the desk owns no project code: {tool} on {path} is inside a project's checkout or a task worktree; \
                 add a backlog item with `backlog_add` and let a task make the change"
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
