//! The hard rules hooks enforce (design section 3.2): the tool guard by role, the `AskUserQuestion` format checks and
//! the `Stop` gate.
//!
//! Every check is pure: the binary gathers the facts (paths, the current branch, remotes, recent tool calls) and asks
//! for a [`Decision`]. Whether a deny blocks or is only logged (shadow mode) is the caller's business.

pub mod ask;
mod backlog_cli;
mod claude_plugin;
pub mod console;
pub mod desk;
pub mod grants;
mod heavy;
mod hook_cli;
mod line_branch;
mod merge_ask;
pub mod paths;
mod pr_comment;
mod release_raw;
pub mod reserved;
mod reset_soft;
mod session_link;
pub mod shell;
pub mod stop;
mod worktree_add;

use serde::Serialize;

use crate::release::COMMAND as RELEASE;
use crate::{Role, RuleId};
use grants::{ForceKind, GrantedGit, PushForm, classify_push, granted_git};
use line_branch::{LineBranches, detaches};
pub use merge_ask::{merge_ask, runs_delivery_merge};
pub use paths::{GuardPath, Places};
pub use reserved::Reserved;
pub use shell::{
    SimpleCommand, Unreadable, commands, keyword_commands, powershell_commands,
    powershell_keyword_commands, quoted_line,
};
use shell::{WideReading, whole_commands};
pub use worktree_add::{WorktreeAdd, worktree_adds};

/// The header of the ask by which the user allows one task a user-only command.
pub const ALLOW_HEADER: &str = "Allow";

/// The header of the ask by which a lead asks the user before its task closes (`[leads] ask_before_close`).
pub const CLOSE_HEADER: &str = "Close";

/// The global skills that deliver a change; a project with its own delivery command forbids them.
pub const DELIVERY_SKILLS: &[&str] = &["commit", "push", "create-pr", "contribute", "ship"];

/// Build tools a worker runs only through `headwork gate run` or `heavy.sh`, and the console never runs.
pub const BUILD_TOOLS: &[&str] = &[
    "cargo", "mvnd", "mvn", "npm", "pnpm", "yarn", "gradle", "gradlew", "make", "rustc", "dotnet",
    "go",
];

/// Subcommands of the headwork CLI that change the machine's state and belong to the user.
///
/// A worker may run only `close` of its own task, `reap --dry-run` and `release --dry-run` among them, and in a
/// project with `install = true` also `install` and a plain `update`. `mcp` is the MCP server, which a worker's own
/// Claude Code starts; from a worker's shell it is refused, while the hidden `mcp-missing` fallback is another word and
/// stays open.
pub const ADMIN_COMMANDS: &[&str] = &[
    "spawn", "queue", "dispatch", "drop", "close", "park", "resume", "tick", "retitle", "launch",
    "finish", "exited", "install", "update", "reap", "mcp", "console", "desk", "comment",
    "release",
];

/// The variables that tell the headwork CLI and MCP server which session calls and which store it acts on.
///
/// A worker's command line never sets or removes them for a headwork command, and never exports or unsets them: the
/// role comes from the store's row of the named session, so naming another session or another store is the one way left
/// to act as someone else (`docs/decisions/2026-12-04-role-from-the-store.md`). `HEADWORK_HOME` stays open to
/// any headwork command when the line points it only at a sandbox home (`headwork dev init`, [`crate::sandbox`]), which
/// the binary confines.
pub const IDENTITY_VARIABLES: &[&str] = &["HEADWORK_SESSION", "HEADWORK_ROLE", "HEADWORK_HOME"];

/// The identity variables a worker's line never writes, whatever program it runs: naming another session or role has no
/// use outside forgery, while `HEADWORK_HOME` also points tests at a scratch store.
const SESSION_VARIABLES: &[&str] = &["HEADWORK_SESSION", "HEADWORK_ROLE"];

/// The identity variable that names the store, the one [`IDENTITY_VARIABLES`] entry a worker may point at a sandbox home.
const HOME_VARIABLE: &str = "HEADWORK_HOME";

/// The identity variable that names the calling session, the one [`SESSION_VARIABLES`] entry a worker may set, and only
/// on a headwork command that also points `HEADWORK_HOME` at a sandbox home ([`sandboxed_session_writes`]), where the
/// binary reads it for `mcp --serve` alone and the store is made up (`docs/decisions/2026-12-06-sandbox-mcp.md`).
const SESSION_VARIABLE: &str = "HEADWORK_SESSION";

/// Shell builtins that set or remove a variable for the rest of the line, each naming it as an argument (`printf` only
/// after `-v`).
const ENV_BUILTINS: &[&str] = &[
    "export", "unset", "declare", "typeset", "readonly", "local", "read", "let", "printf",
];

/// Git subcommands that change a repository, its index or its working tree whatever their arguments.
pub const GIT_WRITES: &[&str] = &[
    "commit",
    "push",
    "pull",
    "reset",
    "checkout",
    "switch",
    "restore",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "am",
    "clean",
    "add",
    "rm",
    "mv",
    "init",
];

/// `git branch` and `git tag` options that delete, rename, copy or force.
const REF_WRITE_FLAGS: &[&str] = &[
    "-d",
    "-D",
    "--delete",
    "-m",
    "-M",
    "--move",
    "-c",
    "-C",
    "--copy",
    "-f",
    "--force",
    "--message",
];

/// `git tag` options that annotate or sign, so make a tag; for `git branch`, `-a` lists every branch instead.
const TAG_WRITE_FLAGS: &[&str] = &["-a", "--annotate", "-s", "--sign"];

/// `git branch` and `git tag` options that make a positional argument a filter of a listing.
const REF_LIST_FLAGS: &[&str] = &[
    "-l",
    "--list",
    "-r",
    "--remotes",
    "--all",
    "-n",
    "-v",
    "-vv",
    "--verbose",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
    "--show-current",
    "--sort",
    "--format",
];

/// `git worktree` actions that add, move or remove worktrees.
const WORKTREE_WRITES: &[&str] = &["add", "remove", "prune", "move", "lock", "unlock", "repair"];

/// Branch names that count as a default branch when the project does not say otherwise.
pub const DEFAULT_BRANCHES: &[&str] = &["main", "master"];

/// A rule's verdict against a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    /// The rule.
    pub rule: RuleId,
    /// Why, in words the model sees.
    pub reason: String,
}

/// What a hook decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum Decision {
    /// Nothing against it.
    Allow,
    /// A rule forbids it.
    Deny(Verdict),
    /// A rule lets it run once rewritten: the hook answers with the new command and no permission decision.
    Rewrite(Rewrite),
}

/// A command a rule rewrites instead of refusing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rewrite {
    /// The rule.
    pub rule: RuleId,
    /// The whole command line to run in place of the original.
    pub command: String,
}

impl Decision {
    fn deny(rule: RuleId, reason: impl Into<String>) -> Self {
        Self::Deny(Verdict {
            rule,
            reason: reason.into(),
        })
    }

    /// The verdict of a deny.
    #[must_use]
    pub const fn verdict(&self) -> Option<&Verdict> {
        match self {
            Self::Allow | Self::Rewrite(_) => None,
            Self::Deny(verdict) => Some(verdict),
        }
    }
}

/// One tool call, as far as the guard reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCall<'a> {
    /// Edit, Write, `MultiEdit` or `NotebookEdit` on a file.
    Write {
        /// The tool.
        tool: &'a str,
        /// The file, as given.
        path: &'a str,
    },
    /// A Bash command.
    Bash {
        /// The command line.
        command: &'a str,
    },
    /// A PowerShell command.
    PowerShell {
        /// The command line.
        command: &'a str,
    },
    /// A skill.
    Skill {
        /// Its name, perhaps `plugin:name`.
        name: &'a str,
    },
    /// A subagent or a workflow.
    Agent {
        /// `Agent`, `Task` or `Workflow`.
        tool: &'a str,
        /// The model it names, if any.
        model: Option<&'a str>,
        /// Whether the prompt carries an `Opus because:` line.
        reason: bool,
    },
    /// Anything the guard does not read.
    Other,
}

/// What the guard knows about the calling session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact about the session"
)]
pub struct Scope {
    /// The role; `None` for an unmanaged session, which the guard always allows.
    pub role: Option<Role>,
    /// The session's working folder.
    pub cwd: String,
    /// Folders the session may write: a worker's worktree or main checkout, the temp folder and the configured extras.
    pub writable: Vec<GuardPath>,
    /// Folders a worker may read and never write.
    pub read_only: Vec<GuardPath>,
    /// Files and folders outside its folder a worker may write, and commit in the repository that holds them: its
    /// project's `extra_writable` for its task kind and the files its brief lists on a `Writes:` line (see [`grants`]).
    pub extra_writable: Vec<GuardPath>,
    /// Delivery and worktree scripts the console may not run, such as `scripts/ship.sh`.
    pub scripts: Vec<String>,
    /// The folders a desk may not change: every configured project's main checkout and every live task or helper worktree.
    pub projects: Vec<GuardPath>,
    /// The configured projects' main checkouts, the part of `projects` a desk may fast-forward on the user's word.
    pub main_checkouts: Vec<GuardPath>,
    /// Whether the desk's newest prompt is one the user typed, not a notification or another session's message; unknown
    /// counts as not typed.
    pub typed_prompt: bool,
    /// The files a desk may not write: headwork's store and its journal files.
    pub protected: Vec<GuardPath>,
    /// Commands only the user runs.
    pub user_only: Vec<String>,
    /// The forms of `user_only` any session runs, such as a read-only verb.
    pub user_only_except: Vec<String>,
    /// The worker's project names its own delivery command.
    pub own_delivery: bool,
    /// The worker's project's own delivery command (`scripts/ship.sh`), whose run without `--no-merge` is a merge for
    /// `merge-ask-unanswered`.
    pub deliver_command: Option<String>,
    /// Repositories a worker may push to, `owner/name`; empty allows any.
    pub allowed_repos: Vec<String>,
    /// The branch checked out in the session's folder.
    pub branch: Option<String>,
    /// The branch a rebase stopped in the session's folder returns to.
    pub rebasing: Option<String>,
    /// The branches that count as default.
    pub default_branches: Vec<String>,
    /// Git remotes of the session's folder: name and `owner/name`.
    pub remotes: Vec<(String, String)>,
    /// The user allowed Fable for this task.
    pub fable_allowed: bool,
    /// A worker's own task name, `<project>-<slug>`, which it may close itself.
    pub task_name: Option<String>,
    /// The backlog items a worker's task may store outputs on with `backlog output add`.
    pub output_items: Vec<i64>,
    /// What `~`, `$HOME` and `/tmp` stand for in paths the session names.
    pub places: Places,
    /// User-only commands the user allowed for this task in an `Allow` ask.
    pub allowed_user_only: Vec<String>,
    /// A worker's project main checkout, which it may fast-forward with `git pull --ff-only` after a merge.
    pub main_checkout: Option<GuardPath>,
    /// A worker may run `headwork install` and a plain `headwork update`: its project is headwork itself.
    pub may_install: bool,
    /// The session is a reviewer lead (a part of kind `review`): it reads, and writes nothing but the scratchpad.
    pub reviewer: bool,
    /// The session is an explorer (a task of kind `explore`): it changes no tracked file of its folder, and writes only
    /// the scratchpad and its `Writes:` paths.
    pub explorer: bool,
    /// The user's `settings.json` still enables the plugin machine-wide, so a `claude` loads it without `--plugin-dir`
    /// and the rule `claude-plugin-dir` asks for no flag.
    pub plugin_machine_wide: bool,
    /// Whether the task's own merge waits on the user's `Merge` answer (`merge-ask-unanswered`).
    pub merge_ask: MergeAsk,
    /// The repository headwork is released from (`[update] project`), whose release workflow only the `release` tool
    /// starts.
    pub release_repo: Option<String>,
    /// The folders of the configured projects other than `[update] project`, where a workflow called `release` is not
    /// headwork's.
    pub other_projects: Vec<GuardPath>,
    /// The rules whose denies block (their `RuleId::mode`). Where two
    /// rules refuse one command, the blocking one is reported, so a shadow rule never hides an enforced one.
    pub enforced: Vec<RuleId>,
}

/// Whether a task's merge waits on the user's answer to its `Merge` ask (rule `merge-ask-unanswered`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MergeAsk {
    /// The task merges without asking, or its `Merge` ask is answered, or the facts were not asked for.
    #[default]
    Clear,
    /// The task's merge mode is `ask` and the user has not answered a `Merge` ask of it.
    Unanswered,
    /// The facts of a task's merge could not be read: the merge is refused under `merge-ask-unanswered`, with this
    /// error.
    Unread(String),
    /// The task is on `merge: auto` and this many comments of the user's on its pull requests are not answered with
    /// `pr_reply`: `gh pr merge` is refused under `merge-auto-comment` until each is answered.
    Comments(usize),
    /// The unanswered comments of a task on `merge: auto` could not be read: `gh pr merge` is refused under
    /// `merge-auto-comment`, with this error.
    CommentsUnread(String),
    /// The task runs an improvement loop and no `Merge` answer covers the pull request in hand: only `headwork wait
    /// --merge`, which reads its files, may merge it.
    LoopUnchecked,
}

/// The first refusal among `denies` whose rule blocks, else the first refusal.
fn enforced_first<const N: usize>(
    scope: &Scope,
    denies: [Option<Decision>; N],
) -> Option<Decision> {
    blocking_first(scope, denies.into_iter().flatten())
}

/// The first of `denies` whose rule blocks, else the first: across the commands of one line too, so a shadow rule's
/// deny of an earlier command (`cargo check && headwork mcp`) never hides an enforced deny of a later one.
fn blocking_first(scope: &Scope, denies: impl IntoIterator<Item = Decision>) -> Option<Decision> {
    let blocks = |decision: &Decision| {
        decision
            .verdict()
            .is_some_and(|verdict| scope.enforced.contains(&verdict.rule))
    };
    let mut first = None;
    for decision in denies {
        if blocks(&decision) {
            return Some(decision);
        }
        first = first.or(Some(decision));
    }
    first
}

/// Decides a tool call by the session's role.
#[must_use]
pub fn check_tool(scope: &Scope, call: &ToolCall<'_>) -> Decision {
    let Some(role) = scope.role else {
        return Decision::Allow;
    };
    match *call {
        ToolCall::Write { tool, path } => check_write(scope, role, tool, path),
        ToolCall::Bash { command } => check_bash(scope, role, command),
        ToolCall::PowerShell { command } => match role {
            Role::Worker => refuse_worker_powershell(),
            Role::Console => check_console_powershell(scope, command),
            Role::Desk => check_desk_powershell(scope, command),
        },
        ToolCall::Skill { name } => check_skill(scope, role, name),
        ToolCall::Agent {
            tool,
            model,
            reason,
        } => check_agent(scope, role, tool, model, reason),
        ToolCall::Other => Decision::Allow,
    }
}

fn check_write(scope: &Scope, role: Role, tool: &str, path: &str) -> Decision {
    let target = scope.places.resolve(&scope.cwd, path);
    if role == Role::Console {
        return console::check_write(scope, tool, path, &target);
    }
    if role == Role::Desk {
        return desk::check_write(scope, tool, path, &target);
    }
    if role == Role::Worker && scope.reviewer {
        let scratch = scope
            .places
            .temp
            .as_deref()
            .is_some_and(|temp| target.is_within(&GuardPath::new(temp)));
        if !scratch {
            return Decision::deny(
                RuleId::ReviewerWrite,
                format!(
                    "a reviewer lead reads and never edits: {tool} on {path} is outside the scratchpad; findings go \
                     back through `review_node_done`, fixes are the implementing lead's"
                ),
            );
        }
        return Decision::Allow;
    }
    let granted = role == Role::Worker
        && scope
            .extra_writable
            .iter()
            .any(|grant| target.is_within(grant));
    let inside = granted || scope.writable.iter().any(|root| target.is_within(root));
    match role {
        Role::Worker if scope.read_only.iter().any(|root| target.is_within(root)) => {
            Decision::deny(
                RuleId::WorkerReadOnly,
                format!(
                    "{path} is under a read-only path of this project; read it, never write it"
                ),
            )
        }
        Role::Worker if !inside && scope.explorer => Decision::deny(
            RuleId::ExploreWrite,
            format!(
                "{tool} on {path} is outside this exploration's folder ({}), the temp folder and the `Writes:` paths of \
                 the brief; findings go into the report",
                scope.cwd
            ),
        ),
        Role::Worker if !inside => Decision::deny(
            RuleId::WorkerEditOutside,
            format!(
                "{tool} on {path} is outside this task's folder ({}); edit only your own worktree or a helper worktree: \
                 make one with the `worktree_add` tool, or with `git worktree add`, which counts once it succeeds",
                scope.cwd
            ),
        ),
        Role::Worker | Role::Console | Role::Desk => Decision::Allow,
    }
}

/// Checks each simple command of a line in turn. It follows `cd` and `pushd`, so a git command sees the folder it runs
/// in; `None` is a folder the guard cannot tell, such as after `cd -` or `popd`.
fn check_bash(scope: &Scope, role: Role, line: &str) -> Decision {
    let mut cwd = Some(scope.cwd.clone());
    let parsed = commands(line);
    let home = LineHome {
        sandbox: writes_only_sandbox_homes(line, &parsed),
        plain: is_plain_line(line),
        sessions: 0,
    };
    let home = LineHome {
        sessions: if home.sandbox {
            parsed.iter().map(sandboxed_session_writes).sum()
        } else {
            0
        },
        ..home
    };
    let mut denies = check_user_only(scope, WideReading::bash(line));
    if role == Role::Worker {
        denies.extend(check_stdin_shell(&parsed, line));
        denies.extend(written_session(line, home.sessions));
        denies.extend(unaccounted_home(&parsed, line, home));
        denies.extend(sandboxed_merge(&parsed, line, home));
    }
    for (at, command) in parsed.iter().enumerate() {
        match command.program_name().as_str() {
            "cd" | "pushd" => {
                cwd = cwd.and_then(|cwd| changed_dir(&scope.places, &cwd, command));
                continue;
            }
            "popd" => {
                cwd = None;
                continue;
            }
            _ => {}
        }
        if let Some(decision) = claude_plugin::claude_command(scope, command) {
            denies.push(decision);
        }
        denies.extend(release_raw::check_release_raw(
            scope,
            command,
            cwd.as_deref(),
        ));
        let decision = match role {
            Role::Worker => check_worker_command(scope, command, home),
            Role::Console => console::check_command(scope, command),
            Role::Desk => desk::check_command(
                scope,
                command,
                cwd.as_deref()
                    .filter(|_| moves_are_plain(parsed.get(..at).unwrap_or_default(), command)),
                !parsed.iter().any(changes_shell_env),
            ),
        };
        if decision != Decision::Allow {
            denies.push(decision);
        }
    }
    if role == Role::Worker {
        denies.extend(check_git_commands(scope, line));
    }
    denies.extend(check_reserved(scope, role, &keyword_commands(line)));
    denies.extend(session_link::check_session_link(&parsed, line));
    if role == Role::Worker && scope.enforced.contains(&RuleId::HeavyUngated) {
        let is_heavy = |decision: &Decision| {
            decision
                .verdict()
                .is_some_and(|verdict| verdict.rule == RuleId::HeavyUngated)
        };
        if denies.iter().any(is_heavy) {
            let others: Vec<Decision> = denies
                .into_iter()
                .filter(|decision| !is_heavy(decision))
                .collect();
            return blocking_first(scope, others).unwrap_or_else(|| {
                Decision::Rewrite(Rewrite {
                    rule: RuleId::HeavyUngated,
                    command: heavy::gated_line(line),
                })
            });
        }
    }
    blocking_first(scope, denies).unwrap_or(Decision::Allow)
}

/// Whether every folder change in `earlier` is one the reader can follow to `command`: made in a shell `command` runs in
/// ([`SimpleCommand::reaches`]), by the shell's own `cd`, `pushd` or `popd` without the `/d` of `cmd`. A move by another name
/// ([`FOLDER_MOVES`]) or inside `builtin` or `eval` is never one.
fn moves_are_plain(earlier: &[SimpleCommand], command: &SimpleCommand) -> bool {
    earlier
        .iter()
        .all(|other| match other.program_name().as_str() {
            "cd" | "pushd" | "popd" => {
                other.reaches(command)
                    && !other
                        .args()
                        .iter()
                        .any(|arg| arg.eq_ignore_ascii_case("/d"))
            }
            "builtin" | "eval" => !other
                .args()
                .iter()
                .flat_map(|arg| arg.split(|c: char| !c.is_ascii_alphanumeric() && c != '-'))
                .any(|word| FOLDER_MOVES.contains(&word)),
            name => !FOLDER_MOVES.contains(&name),
        })
}

/// Whether a command sets or removes variables for the commands after it: a builtin of [`ENV_BUILTINS`]
/// (`printf` only with `-v`), or assignments with no program.
fn changes_shell_env(command: &SimpleCommand) -> bool {
    match command.program_name().as_str() {
        "" => !command.changed_env().is_empty(),
        "printf" => command.args().iter().any(|arg| arg.starts_with("-v")),
        name => ENV_BUILTINS.contains(&name),
    }
}

/// The folder a `cd` moves to from `cwd`: its first operand, the home folder without one, unknown for `cd -`.
fn changed_dir(places: &Places, cwd: &str, command: &SimpleCommand) -> Option<String> {
    let target = command
        .args()
        .iter()
        .map(String::as_str)
        .find(|arg| *arg == "-" || !arg.starts_with('-'))
        .unwrap_or("~");
    (target != "-").then(|| places.resolve(cwd, target).as_str().to_owned())
}

fn paid_eval(command: &SimpleCommand) -> Option<&'static str> {
    headwork_args(command).and_then(crate::eval::paid_command)
}

/// The refusals of the project's `user_only` commands a line runs, read by [`reserved`].
fn check_user_only(scope: &Scope, reading: WideReading) -> Vec<Decision> {
    let reserved = Reserved {
        patterns: &scope.user_only,
        except: &scope.user_only_except,
    };
    let start = reserved::Start {
        cwd: &scope.cwd,
        places: &scope.places,
    };
    reserved
        .run_by(reading, start)
        .into_iter()
        .filter_map(|pattern| refuse_user_only(scope, pattern))
        .collect()
}

/// The refusal of a paid eval command.
fn check_paid(scope: &Scope, command: &SimpleCommand) -> Option<Decision> {
    paid_eval(command).and_then(|pattern| refuse_user_only(scope, pattern))
}

/// The refusal of a command that runs `pattern`, unless the user allowed it for this task.
fn refuse_user_only(scope: &Scope, pattern: &str) -> Option<Decision> {
    let allowed = scope
        .allowed_user_only
        .iter()
        .any(|allowed| allowed == pattern);
    (!allowed).then(|| {
            let ask = if scope.task_name.is_some() {
                format!(
                    "ask the user to run it, or to allow it for this task with an `AskUserQuestion` headed `{ALLOW_HEADER}` \
                     that names `{pattern}` and offers an option starting with `Allow`"
                )
            } else {
                "ask the user to run it".to_owned()
            };
            Decision::deny(
                RuleId::UserOnly,
                format!("`{pattern}` is the user's alone (publishing, uploads, releases, logins, paid runs); {ask}"),
            )
        })
}

/// The refusals of commands reserved for the user among those behind a reserved word of the shell
/// ([`keyword_commands`]): the paid eval commands and the headwork CLI commands the role leaves to the user. Besides
/// [`check_user_only`] no other rule reads such a command (`docs/decisions/2026-12-24-default-branch-pushes-and-loops.md`).
fn check_reserved(scope: &Scope, role: Role, behind: &[SimpleCommand]) -> Vec<Decision> {
    behind
        .iter()
        .filter_map(|command| {
            check_paid(scope, command).or_else(|| match role {
                Role::Worker => check_admin(scope, command, LineHome::default()),
                Role::Console => console::check_admin(command),
                Role::Desk => desk::check_admin(scope, command),
            })
        })
        .collect()
}

/// The folder a worker's command runs in, and whether every folder change before it is one the reader can follow.
#[derive(Debug, Clone, Copy)]
struct AtFolder<'a> {
    cwd: Option<&'a str>,
    followed: bool,
}

fn check_worker_command(scope: &Scope, command: &SimpleCommand, home: LineHome) -> Decision {
    if let Some(decision) = check_unreadable(command) {
        return decision;
    }
    if let Some(decision) = check_paid(scope, command) {
        return decision;
    }
    if let Some(decision) = check_identity_env(command, home) {
        return decision;
    }
    if let Some(decision) = check_admin(scope, command, home) {
        return decision;
    }
    if !(home.sandbox && assigns_only_sandbox_homes(command))
        && let Some(decision) = backlog_cli::backlog_command(command, &scope.output_items)
    {
        return decision;
    }
    if let Some(decision) = hook_cli::hook_command(command) {
        return decision;
    }
    if scope.reviewer
        && let Some(decision) = check_reviewer_command(command)
    {
        return decision;
    }
    if scope.explorer
        && let Some(decision) = check_explorer_pr(command)
    {
        return decision;
    }
    if let Some(decision) = enforced_first(scope, [merge_ask::check_merge_ask(scope, command)]) {
        return decision;
    }
    if let Some(decision) = pr_comment::check_pr_comment_raw(command) {
        return decision;
    }
    if let Some(decision) = heavy::check_heavy(command) {
        return decision;
    }
    Decision::Allow
}

/// The git rules of a worker's line, read with every substitution inside its word ([`whole_commands`]), so a push keeps
/// all the words that say where it goes. It follows `cd` and `pushd` as [`check_bash`] does, but a move inside a
/// substitution counts only for the commands it [reaches](SimpleCommand::reaches).
fn check_git_commands(scope: &Scope, line: &str) -> Vec<Decision> {
    let parsed = whole_commands(line);
    let mut branches = LineBranches::new(scope);
    let mut denies = Vec::new();
    for (at, command) in parsed.iter().enumerate() {
        if command.program_name() != "git" {
            continue;
        }
        let earlier: Vec<SimpleCommand> = parsed
            .iter()
            .take(at)
            .filter(|other| !other.is_nested() || other.reaches(command))
            .cloned()
            .collect();
        let cwd = earlier.iter().try_fold(scope.cwd.clone(), |cwd, other| {
            match other.program_name().as_str() {
                "cd" | "pushd" => changed_dir(&scope.places, &cwd, other),
                "popd" => None,
                _ => Some(cwd),
            }
        });
        let at_folder = AtFolder {
            cwd: cwd.as_deref(),
            followed: moves_are_plain(&earlier, command),
        };
        let decision = check_git(scope, command, at_folder, &mut branches);
        if decision != Decision::Allow {
            denies.push(decision);
        }
    }
    denies
}

fn check_git(
    scope: &Scope,
    command: &SimpleCommand,
    at: AtFolder<'_>,
    branches: &mut LineBranches,
) -> Decision {
    let Some(line) = git_line(command) else {
        return Decision::Allow;
    };
    if let Some(decision) = check_git_shape(&line) {
        return decision;
    }
    let GitLine { sub, args, .. } = line;
    let cwd = at.cwd;
    let folder = git_folder(scope, command, cwd.filter(|_| at.followed));
    let spared = kind_rules_spare(scope, command, at);
    let refusal = match check_git_outside(scope, command, cwd, &sub, &args) {
        GitPlace::Own if spared => None,
        GitPlace::Own => check_kind_git(scope, &sub, &args),
        GitPlace::Granted if scope.reviewer => check_kind_git(scope, &sub, &args),
        GitPlace::Granted => return Decision::Allow,
        GitPlace::Refused(decision) => Some(decision),
    };
    if let Some(refusal) = refusal {
        let forced = (sub == "push")
            .then(|| push_decision(scope, &args, command, folder.as_ref(), branches))
            .filter(|decision| {
                decision.verdict().is_some_and(|verdict| {
                    matches!(
                        verdict.rule,
                        RuleId::WorkerForcePush | RuleId::WorkerDefaultBranch
                    )
                })
            });
        return enforced_first(scope, [Some(refusal), forced]).unwrap_or(Decision::Allow);
    }
    branches.note(scope, folder.as_ref(), &sub, &args);
    match sub.as_str() {
        "commit" if branches.commits_on_default(scope, folder.as_ref(), command.follows_or()) => {
            Decision::deny(
                RuleId::WorkerDefaultBranch,
                "never commit on the default branch: create a kebab-case branch first",
            )
        }
        "push" => push_decision(scope, &args, command, folder.as_ref(), branches),
        "reset" => reset_soft::check_reset_soft(&args).unwrap_or(Decision::Allow),
        _ => Decision::Allow,
    }
}

/// Whether `reviewer-write` and `explore-write` leave a git command alone for where it acts: every folder it names (its
/// `--git-dir` and `--work-tree`, else its working folder) lies in a repository under the temp folder or comes from an
/// unread variable, or the working folder cannot be told at all, as after `cd -`. A move the command may not be reached
/// by ([`moves_are_plain`]) spares nothing: it is judged from the session's folder.
#[must_use]
fn kind_rules_spare(scope: &Scope, command: &SimpleCommand, at: AtFolder<'_>) -> bool {
    let cwd = if at.followed {
        at.cwd
    } else {
        Some(scope.cwd.as_str())
    };
    let Some(cwd) = cwd else {
        return true;
    };
    let mut folder = scope.places.resolve(&scope.cwd, cwd);
    let mut named = Vec::new();
    let mut names_repository = false;
    let mut words = command.args().iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "-C" => {
                if let Some(next) = words.next() {
                    folder = scope.places.resolve(folder.as_str(), next);
                }
            }
            "-c" | "--namespace" => {
                words.next();
            }
            "--git-dir" => {
                names_repository = true;
                named.extend(words.next());
            }
            "--work-tree" => named.extend(words.next()),
            flag if flag.starts_with('-') => {
                if let Some(dir) = flag.strip_prefix("--git-dir=") {
                    names_repository = true;
                    named.push(dir);
                }
                named.extend(flag.strip_prefix("--work-tree="));
            }
            _ => break,
        }
    }
    let spared =
        |folder: &GuardPath| hides_folder(folder) || LineBranches::is_scratch(scope, folder);
    (names_repository || spared(&folder))
        && named
            .iter()
            .all(|name| spared(&scope.places.resolve(folder.as_str(), name)))
}

/// Whether the folder's name comes from a variable or a substitution the line does not spell out.
#[must_use]
fn hides_folder(folder: &GuardPath) -> bool {
    folder.as_str().contains(['$', '`'])
}

/// The git writes a reviewer lead or an explorer may not run outside a repository under the temp folder: an explorer
/// commits and pushes nothing, a reviewer lead only moves its review worktree.
#[must_use]
fn check_kind_git(scope: &Scope, sub: &str, args: &[String]) -> Option<Decision> {
    if scope.reviewer && changes_for_reviewer(sub, args) && !moves_worktree(sub, args) {
        return Some(Decision::deny(
            RuleId::ReviewerWrite,
            format!(
                "a reviewer lead changes no commit, branch or tag: `git {sub}` is refused outside a repository under \
                 the temp folder; move your review worktree with `fetch`, `checkout`, `switch --detach`, `restore` or \
                 `reset`"
            ),
        ));
    }
    (scope.explorer && matches!(sub, "commit" | "push")).then(|| {
        Decision::deny(
            RuleId::ExploreWrite,
            format!(
                "an explorer commits and pushes only the paths its brief's `Writes:` line grants: `git {sub}` is \
                 refused here; a repository under the temp folder is free"
            ),
        )
    })
}

/// Whether a git command is a write to a reviewer lead: every [`is_git_write`], and what that leaves to a worker's other
/// rules: a fetch into a named branch, `update-ref`, a two-argument `symbolic-ref` and an `apply` that patches files.
#[must_use]
fn changes_for_reviewer(sub: &str, args: &[String]) -> bool {
    let has = |flags: &[&str]| args.iter().any(|arg| flags.contains(&arg.as_str()));
    let positional = args.iter().filter(|arg| !arg.starts_with('-')).count();
    match sub {
        "fetch" => names_destination(args),
        "update-ref" => true,
        "symbolic-ref" => positional > 1 || has(&["-d", "--delete"]),
        "apply" => has(&["--apply"]) || !has(&["--check", "--stat", "--numstat", "--summary"]),
        sub => is_git_write(sub, args),
    }
}

/// Whether a `git fetch` names where to store what it fetches, which writes a branch or a tag.
fn names_destination(args: &[String]) -> bool {
    args.iter()
        .filter(|arg| !arg.starts_with('-'))
        .skip(1)
        .any(|refspec| refspec.contains(':'))
}

/// Whether the words of a `git checkout` without `--detach` surely leave no branch checked out: paths after `--`, a
/// commit with paths, `.`, nothing, or one commit that [detaches]. A lone name such as `release/1.2` may be a branch.
#[must_use]
fn keeps_detached(args: &[String]) -> bool {
    if args.iter().skip_while(|arg| *arg != "--").nth(1).is_some() {
        return true;
    }
    let mut words = args.iter().map(String::as_str);
    let mut names = Vec::new();
    while let Some(word) = words.next() {
        if word == "--conflict" {
            words.next();
        } else if word == "-" || !word.starts_with('-') {
            names.push(word);
        }
    }
    match names.as_slice() {
        [name] => *name == "." || detaches(name),
        _ => true,
    }
}

/// Whether a git write only moves the worktree it runs in: no new branch, and no branch left checked out, where a later
/// `reset` would rewrite it.
#[must_use]
fn moves_worktree(sub: &str, args: &[String]) -> bool {
    let has_letter = |letters: &[char]| {
        args.iter().any(|arg| {
            arg.starts_with('-') && !arg.starts_with("--") && arg.contains(|c| letters.contains(&c))
        })
    };
    let has_long = |flags: &[&str]| {
        args.iter()
            .any(|arg| flags.contains(&arg.split('=').next().unwrap_or(arg)))
    };
    match sub {
        "checkout" => {
            !has_letter(&['b', 'B', 't'])
                && !has_long(&["--orphan", "--track"])
                && (has_long(&["--detach", "--patch"])
                    || has_letter(&['p'])
                    || keeps_detached(args))
        }
        "switch" => {
            (has_letter(&['d']) || has_long(&["--detach"]))
                && !has_letter(&['c', 'C'])
                && !has_long(&["--create", "--force-create", "--orphan"])
        }
        "init" | "restore" | "reset" => true,
        _ => false,
    }
}

/// [`check_push`] with what the line has done to `folder`'s checkout before the push.
fn push_decision(
    scope: &Scope,
    args: &[String],
    command: &SimpleCommand,
    folder: Option<&GuardPath>,
    branches: &LineBranches,
) -> Decision {
    let on_default = branches.pushes_default(scope, folder, command.follows_or());
    let known = branches
        .checked_out(scope, folder)
        .is_some_and(|branch| branch != "HEAD");
    check_push(scope, args, on_default, known)
}

/// A pull request write or merge, spelled as run: a `gh pr` write or `headwork wait --merge`.
#[must_use]
fn pr_write(command: &SimpleCommand) -> Option<String> {
    if is_wait_merge(command) {
        Some("`headwork wait --merge`".to_owned())
    } else if command.program_name() == "gh" {
        gh_pr_write(command)
    } else {
        None
    }
}

/// A reviewer lead's pull request write or merge.
fn check_reviewer_command(command: &SimpleCommand) -> Option<Decision> {
    let what = pr_write(command)?;
    Some(Decision::deny(
        RuleId::ReviewerWrite,
        format!(
            "a reviewer lead opens and changes no pull request: {what} is the implementing lead's; hand your findings \
             back with `review_node_done`"
        ),
    ))
}

/// `gh pr` subcommands that change a pull request, spelled as run, or `None` for a read.
fn gh_pr_write(command: &SimpleCommand) -> Option<String> {
    let args: Vec<&str> = command.args().iter().map(String::as_str).collect();
    matches!(
        args.as_slice(),
        [
            "pr",
            "create" | "merge" | "edit" | "close" | "comment" | "review",
            ..
        ]
    )
    .then(|| format!("`gh {}`", args.join(" ")))
}

/// An explorer's `gh pr` write.
fn check_explorer_pr(command: &SimpleCommand) -> Option<Decision> {
    let what = pr_write(command)?;
    Some(Decision::deny(
        RuleId::ExploreWrite,
        format!(
            "an explorer opens and changes no pull request: {what}; its findings go into the report"
        ),
    ))
}

/// A worker running an admin command of the headwork CLI, other than closing its own task.
fn check_admin(scope: &Scope, command: &SimpleCommand, home: LineHome) -> Option<Decision> {
    let args = headwork_args(command)?;
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help" | "-V" | "--version"))
    {
        return None;
    }
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'));
    let sub = words.next()?;
    if !ADMIN_COMMANDS.contains(&sub) {
        return None;
    }
    if sub == "close"
        && let (Some(own), Some(name)) = (scope.task_name.as_deref(), words.next())
        && (name == own || name.replacen('/', "-", 1) == own)
    {
        return None;
    }
    if sub == "mcp" && assigns_only_sandbox_homes(command) {
        return None;
    }
    if sub == "tick"
        && home.sandbox
        && home.plain
        && assigns_only_sandbox_homes(command)
        && plain_tick(args)
    {
        return None;
    }
    if sub == "install" && scope.may_install {
        return None;
    }
    if sub == "update" && scope.may_install && plain_update(args) {
        return None;
    }
    if matches!(sub, "reap" | "release") && args.iter().any(|arg| arg == "--dry-run") {
        return None;
    }
    if sub == "release" {
        return Some(Decision::deny(
            RuleId::WorkerAdmin,
            format!(
                "a worker does not run `{RELEASE}` itself: ask the user with an `AskUserQuestion` headed `{ALLOW_HEADER}` \
                 that names `{RELEASE}`, then call the `release` tool, which a worker of headwork has"
            ),
        ));
    }
    Some(Decision::deny(
        RuleId::WorkerAdmin,
        format!(
            "`headwork {sub}` is the user's: ask the user to do it; \
             a worker only closes itself, with `headwork close <its own name>`"
        ),
    ))
}

/// Whether the line holds none of the characters around which the reader can lose a word the shell keeps: a redirection or
/// here-document (`<`, `>`), a comment (`#`), an expansion or substitution (`$`, `(`, `)`) or an escape (`\`). Only `2>&1`
/// standing as a word of its own is let through.
fn is_plain_line(line: &str) -> bool {
    let mut rest = line;
    let mut kept = String::with_capacity(line.len());
    while let Some((before, after)) = rest.split_once(" 2>&1") {
        kept.push_str(before);
        if !(after.is_empty() || after.starts_with([' ', '\t', '\n', '|', ';', '&'])) {
            kept.push_str(" 2>&1");
        }
        rest = after;
    }
    kept.push_str(rest);
    !kept.contains(['<', '>', '#', '$', '(', ')', '\\'])
}

/// Whether the words of a `headwork tick` are only ones that leave the scheduler alone. A list of what is allowed, not of
/// `--install` and `--uninstall`: a word the reader cannot resolve (`$FLAG`, `--inst$X`) could become either.
fn plain_tick(args: &[String]) -> bool {
    args.iter().all(|arg| {
        matches!(
            arg.as_str(),
            "tick" | "--json" | "--nudge" | "--loop" | "--runs" | "--every-s"
        ) || arg
            .strip_prefix("--runs=")
            .or_else(|| arg.strip_prefix("--every-s="))
            .unwrap_or(arg)
            .chars()
            .all(|c| c.is_ascii_digit())
    })
}

/// What a line lets its commands do with `HEADWORK_HOME` ([`check_identity_env`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LineHome {
    /// Every write of `HEADWORK_HOME` on the line points it at a sandbox home ([`writes_only_sandbox_homes`]).
    sandbox: bool,
    /// How many `HEADWORK_SESSION` writes the line makes in headwork commands that carry a sandbox `HEADWORK_HOME` of their
    /// own ([`sandboxed_session_writes`]); zero unless `sandbox`.
    sessions: usize,
    /// Whether the words the reader lists for the line are sure to be all the shell passes on ([`is_plain_line`]).
    plain: bool,
}

/// A worker's command that changes which session or store the headwork CLI acts for: a headwork command whose line sets
/// or removes one of [`IDENTITY_VARIABLES`] (an assignment in front, `env NAME=`, `env -u NAME`, `env -i`), a command of
/// assignments alone naming one (`HEADWORK_SESSION=x; headwork mcp`, which changes the exported variable), or a builtin
/// such as `export` or `unset` naming one. Names compare without case, as Windows reads its environment.
///
/// `HEADWORK_HOME` opens in one case: on a Bash line whose every write
/// of it names a sandbox home (`home.sandbox`, see [`writes_only_sandbox_homes`]) it is open to every command, so a worker
/// runs any headwork command over a home made with `headwork dev init <name>`
/// (`HEADWORK_HOME=target/headwork-dev/demo headwork board`); the binary confines what runs over such a home. Any other
/// line with a headwork command leaves it closed to the writes this reads; the mere text
/// mentions [`unaccounted_home`] counts are a separate, narrower check ([`runs_over_home`], [`home_mentions`];
/// `docs/decisions/2026-12-11-worker-admin-heredocs.md`). `HEADWORK_SESSION` and `HEADWORK_ROLE` are
/// never open: any command that sets or removes one of [`SESSION_VARIABLES`] is refused, headwork or not
/// (`env -u HEADWORK_SESSION python x`).
fn check_identity_env(command: &SimpleCommand, home: LineHome) -> Option<Decision> {
    let args = headwork_args(command);
    let home_open = home.sandbox;
    let session_open = args.is_some() && session_writes_accounted(command, home);
    let identity = |name: &str| {
        IDENTITY_VARIABLES
            .iter()
            .find(|known| known.eq_ignore_ascii_case(name))
            .copied()
            .filter(|known| !(home_open && *known == HOME_VARIABLE))
            .filter(|known| !(session_open && *known == SESSION_VARIABLE))
    };
    let changed = if args.is_some() || command.program().is_empty() {
        command.changed_env().iter().find_map(|name| {
            if name == shell::ALL_VARIABLES {
                Some("every variable")
            } else {
                identity(name)
            }
        })
    } else if ENV_BUILTINS.contains(&command.program_name().as_str()) {
        let args = command.args();
        let named: Vec<&String> = if command.program_name() == "printf" {
            args.windows(2)
                .filter(|pair| pair[0] == "-v")
                .map(|pair| &pair[1])
                .collect()
        } else {
            args.iter().filter(|arg| !arg.starts_with('-')).collect()
        };
        named
            .into_iter()
            .find_map(|arg| identity(arg.split_once('=').map_or(arg.as_str(), |(name, _)| name)))
    } else {
        command.changed_env().iter().find_map(|name| {
            SESSION_VARIABLES
                .iter()
                .find(|known| known.eq_ignore_ascii_case(name))
                .copied()
        })
    }?;
    Some(identity_deny(changed))
}

/// How a worker points `HEADWORK_HOME` at a sandbox home, the form [`writes_only_sandbox_homes`] accepts.
const SANDBOX_HINT: &str = "to try a dev build, point HEADWORK_HOME at a sandbox home made with `headwork dev init <name>`, a \
     path ending `target/headwork-dev/<name>` written out in full (no `$`, `~` or `..`, and no braces or backticks on the \
     line), set by `HEADWORK_HOME=<path>` in front of the command, `env HEADWORK_HOME=<path>` or a plain \
     `export HEADWORK_HOME=<path>`, naming HEADWORK_HOME nowhere else on the line";

/// The refusal of a worker's command that changes `changed`, one of [`IDENTITY_VARIABLES`] or every variable.
fn identity_deny(changed: &str) -> Decision {
    Decision::deny(
        RuleId::WorkerAdmin,
        format!(
            "the command changes {changed} for headwork, which names the session and store it acts for: run headwork with \
             the environment your session was started with; what is the user's, ask the user to do; {SANDBOX_HINT}"
        ),
    )
}

/// A worker's Bash line that runs a headwork command over its home ([`runs_over_home`]) and names `HEADWORK_HOME`
/// (counted as [`home_mentions`] counts) without every mention being a sandbox write. It catches the writes the reader
/// does not see as such, so they cannot change the home of a later headwork command on the line:
/// `eval HEADWORK_HOME=/x; headwork board`, `builtin export HEADWORK_HOME=/x; headwork board`.
fn unaccounted_home(parsed: &[SimpleCommand], line: &str, home: LineHome) -> Option<Decision> {
    let runs_headwork = parsed.iter().any(runs_over_home);
    (runs_headwork && !home.sandbox && home_mentions(line, parsed) > 0)
        .then(|| identity_deny(HOME_VARIABLE))
}

/// A worker's `headwork wait --merge` on a line that names `HEADWORK_HOME` at all: a sandbox home must not decide a real
/// merge.
fn sandboxed_merge(parsed: &[SimpleCommand], line: &str, home: LineHome) -> Option<Decision> {
    (parsed.iter().any(is_wait_merge) && (home.sandbox || home_mentions(line, parsed) > 0))
        .then(|| identity_deny(HOME_VARIABLE))
}

/// Whether a command runs headwork over the store `HEADWORK_HOME` names: any headwork command but `headwork wait` and
/// `headwork migrate check`. `headwork migrate check` never locates a home; `headwork wait` opens the home's store only to
/// read its target and to register its own wait there, so another home gives it no power over the real one.
/// `headwork gate run` counts whatever it runs: it reads the gate's slot count, slot folder and program paths from the
/// home's config.
fn runs_over_home(command: &SimpleCommand) -> bool {
    let Some(args) = headwork_args(command) else {
        return false;
    };
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'));
    !matches!(
        (words.next(), words.next()),
        (Some("wait"), _) | (Some("migrate"), Some("check"))
    )
}

/// How often `line` names `HEADWORK_HOME`, without case and with quotes, backslashes, line continuations and cmd's `^`
/// carets dropped, so a name the reader puts together from escaped or quoted pieces (`HEADWORK_HO\ME`) counts too.
///
/// Here-document bodies do not count ([`shell::without_heredoc_bodies`]): they are data for the command they feed
/// (`cat <<EOF > test.rs`, `python - <<EOF`). The whole line counts when it is too involved to strip safely (a
/// substitution, `${`, `$'`, `((`, a continuation, `BASH_ENV`), and when a command of the line loads text into the shell
/// itself ([`loads_into_shell`]: `read`, `mapfile`, `source`, `eval`), since what a body holds or writes can come back
/// there as a write; a shell fed its script from stdin is refused by [`check_stdin_shell`] whatever the body says.
fn home_mentions(line: &str, parsed: &[SimpleCommand]) -> usize {
    let counted = shell::without_heredoc_bodies(line)
        .filter(|_| !parsed.iter().any(loads_into_shell))
        .unwrap_or_else(|| line.to_owned());
    counted
        .replace("\\\n", "")
        .replace(['\\', '\'', '"', '^'], "")
        .to_ascii_lowercase()
        .matches("headwork_home")
        .count()
}

/// Whether the command reads text into the running shell, where it can become a write the reader never sees: `read`,
/// `mapfile`, `readarray`, `source`, `.` or `eval`, also behind `builtin`, `command` or `exec`.
fn loads_into_shell(command: &SimpleCommand) -> bool {
    const LOADERS: [&str; 6] = ["read", "mapfile", "readarray", "source", ".", "eval"];
    let name = command.program_name();
    LOADERS.contains(&name.as_str())
        || (matches!(name.as_str(), "builtin" | "command" | "exec")
            && command
                .args()
                .iter()
                .find(|arg| !arg.starts_with('-'))
                .is_some_and(|arg| LOADERS.contains(&arg.to_lowercase().as_str())))
}

/// A command the reader could not see into ([`SimpleCommand::unreadable`]): a launcher or `bash -c` nested past
/// [`shell::MAX_DEPTH`], or `powershell -EncodedCommand`, whose base64 script can never be read.
fn check_unreadable(command: &SimpleCommand) -> Option<Decision> {
    let reason = match command.unreadable()? {
        Unreadable::TooDeep => {
            "the command nests launchers or `bash -c` too deep to read; run the command directly"
        }
        Unreadable::Encoded => {
            "`powershell -EncodedCommand` hides what it runs; pass the command in plain text with `-Command`"
        }
    };
    Some(Decision::deny(RuleId::WorkerAdmin, reason))
}

/// A worker's line whose text writes one of [`SESSION_VARIABLES`], whatever program it runs and however deep in a
/// launcher's quotes: the name, without case and with cmd's `^` carets dropped, followed by optional `}`, `]`, quotes and
/// blanks and then a lone `=` (not `==`). That covers `NAME=x prog`, `set NAME=x` in cmd, `$env:NAME="x"` in PowerShell
/// and `os.environ['NAME'] = 'x'` in `python -c`. A Bash read stays open: after a bare `$` the name is never written
/// (`[ "$NAME" = x ]`), and after `${` only by `${NAME=x}` or `${NAME:=x}`.
///
/// `HEADWORK_SESSION` may be written `accounted` times ([`LineHome::sessions`]); `HEADWORK_ROLE` never.
fn written_session(line: &str, accounted: usize) -> Option<Decision> {
    let lower = line.to_ascii_lowercase().replace('^', "");
    let named = SESSION_VARIABLES.iter().find(|name| {
        let needle = name.to_ascii_lowercase();
        let allowed = if **name == SESSION_VARIABLE {
            accounted
        } else {
            0
        };
        lower
            .match_indices(&needle)
            .filter(|(at, _)| {
                let before = lower.get(..*at).unwrap_or_default();
                let after = lower.get(*at + needle.len()..).unwrap_or_default();
                assigns(before, after)
            })
            .count()
            > allowed
    })?;
    Some(Decision::deny(
        RuleId::WorkerAdmin,
        format!(
            "the line writes {named}, which names the session headwork acts for: run commands with the environment your \
             session was started with"
        ),
    ))
}

/// Whether the command's own words assign `HEADWORK_HOME` at least once and only to sandbox homes: the store it runs
/// over is made up, so `headwork mcp --serve` there is a trial, not the real server.
fn assigns_only_sandbox_homes(command: &SimpleCommand) -> bool {
    let mut homes = command
        .own_assignments()
        .filter(|(name, _)| name.eq_ignore_ascii_case(HOME_VARIABLE))
        .peekable();
    homes.peek().is_some()
        && homes
            .all(|(_, value)| crate::sandbox::is_sandbox_home(value) && !value.contains(['[', ']']))
}

/// The `HEADWORK_SESSION` assignments of a headwork command that, in the same words, also assigns a sandbox
/// `HEADWORK_HOME` ([`crate::sandbox::is_sandbox_home`], no glob characters): the command runs over a made-up store, so
/// the session it names cannot forge a role anywhere real. Zero for any other command.
fn sandboxed_session_writes(command: &SimpleCommand) -> usize {
    if headwork_args(command).is_none() {
        return 0;
    }
    if !assigns_only_sandbox_homes(command) {
        return 0;
    }
    command
        .own_assignments()
        .filter(|(name, _)| name.eq_ignore_ascii_case(SESSION_VARIABLE))
        .count()
}

/// Whether every change of `HEADWORK_SESSION` the command makes is one [`sandboxed_session_writes`] counts: an `env -u`,
/// an assignment inside a `bash -c` or any other form the reader lists but does not count as the command's own leaves it
/// closed.
fn session_writes_accounted(command: &SimpleCommand, home: LineHome) -> bool {
    let counted = sandboxed_session_writes(command);
    home.sandbox
        && counted > 0
        && command
            .changed_env()
            .iter()
            .filter(|name| name.eq_ignore_ascii_case(SESSION_VARIABLE))
            .count()
            == counted
}

/// Whether a variable name with `before` in front of it and `after` behind it is assigned (see [`written_session`]).
fn assigns(before: &str, after: &str) -> bool {
    if before.ends_with("${") {
        return after.starts_with('=') || after.starts_with(":=");
    }
    if before.ends_with('$') {
        return false;
    }
    let rest = after.trim_start_matches(['}', ']', '\'', '"', ' ', '\t']);
    rest.starts_with('=') && !rest.starts_with("==")
}

/// Whether every write of `HEADWORK_HOME` on a Bash line points it at a sandbox home
/// ([`crate::sandbox::is_sandbox_home`]), and there is at least one. A write is a `HEADWORK_HOME=value` word the reader
/// lists as an assignment ([`SimpleCommand::own_assignments`]: in front of a command, after `env` or another wrapper, or a
/// command of assignments alone) or an argument of an `export` with no options; its value, as the shell gives it after
/// removing quotes, must be a sandbox path with no `[` or `]` a glob could expand.
///
/// Forms the reader does not list as writes must not hide another one, so the line must name `HEADWORK_HOME` exactly as
/// many times as it has such writes, counted without case and with quotes, backslashes, line continuations and cmd's `^`
/// carets dropped, so `HEADWORK_HO\ME` counts too: `unset`, `env -u`, `read`, `declare`, `local`, `export -n`,
/// `HEADWORK_HOME+=`, an array index, `eval`, `builtin export`, a nameref, an assignment in front of `bash -c` and even a
/// read such as `$HEADWORK_HOME` each add a mention no write accounts for; a here-document body adds one only as
/// [`home_mentions`] says. The line holds no backtick and no brace either: the reader ends a word at them where the
/// shell does not, so the value it reads could be shorter than the one the shell assigns.
fn writes_only_sandbox_homes(line: &str, parsed: &[SimpleCommand]) -> bool {
    if line.contains(['`', '{', '}']) {
        return false;
    }
    let mut writes = 0_usize;
    for command in parsed {
        let plain_export = command.program_name() == "export"
            && command
                .args()
                .iter()
                .all(|arg| !arg.starts_with(['-', '+']));
        let exported = command
            .args()
            .iter()
            .filter(|_| plain_export)
            .filter_map(|arg| arg.split_once('='));
        for (_, value) in command
            .own_assignments()
            .chain(exported)
            .filter(|(name, _)| name.eq_ignore_ascii_case(HOME_VARIABLE))
        {
            if !crate::sandbox::is_sandbox_home(value) || value.contains(['[', ']']) {
                return false;
            }
            writes += 1;
        }
    }
    writes > 0 && home_mentions(line, parsed) == writes
}

/// A worker's line with a shell that reads its script from stdin ([`SimpleCommand::reads_stdin`]: `echo ... | bash`,
/// `bash <<'EOF'`) and that names headwork anywhere, here-document bodies included: the reader does not parse what such
/// a shell runs, so the line is refused whole. Every identity variable's name holds `headwork` too.
fn check_stdin_shell(parsed: &[SimpleCommand], line: &str) -> Option<Decision> {
    (parsed.iter().any(SimpleCommand::reads_stdin) && line.to_lowercase().contains("headwork"))
        .then(|| {
            Decision::deny(
                RuleId::WorkerAdmin,
                "a shell fed from stdin hides what it runs; run headwork commands directly",
            )
        })
}

/// The commands that change the folder of the shell they run in, in Bash, `cmd` and PowerShell.
const FOLDER_MOVES: [&str; 8] = [
    "cd",
    "chdir",
    "sl",
    "set-location",
    "pushd",
    "push-location",
    "popd",
    "pop-location",
];

/// The folder every command of a PowerShell line runs in: the session's, unless the line moves (`cd` and its aliases).
fn powershell_folder<'a>(scope: &'a Scope, parsed: &[SimpleCommand]) -> Option<&'a str> {
    let moves = parsed
        .iter()
        .any(|command| FOLDER_MOVES.contains(&command.program_name().as_str()));
    (!moves).then_some(scope.cwd.as_str())
}

/// The raw release dispatches of a PowerShell line, of any session kind.
fn powershell_releases(scope: &Scope, parsed: &[SimpleCommand]) -> Vec<Decision> {
    let folder = powershell_folder(scope, parsed);
    parsed
        .iter()
        .filter_map(|command| release_raw::check_release_raw(scope, command, folder))
        .collect()
}

/// A console's PowerShell line: on every command, the console's rules as in Bash.
fn check_console_powershell(scope: &Scope, line: &str) -> Decision {
    let parsed = powershell_commands(line);
    let denies: Vec<Decision> = parsed
        .iter()
        .map(|command| {
            claude_plugin::claude_command(scope, command)
                .unwrap_or_else(|| console::check_command(scope, command))
        })
        .filter(|decision| *decision != Decision::Allow)
        .chain(check_user_only(scope, WideReading::powershell(line)))
        .chain(check_reserved(
            scope,
            Role::Console,
            &powershell_keyword_commands(line),
        ))
        .chain(powershell_releases(scope, &parsed))
        .collect();
    blocking_first(scope, denies).unwrap_or(Decision::Allow)
}

fn check_desk_powershell(scope: &Scope, line: &str) -> Decision {
    let parsed = powershell_commands(line);
    let folder = powershell_folder(scope, &parsed);
    let steady = !["env:", "environmentvariable"]
        .iter()
        .any(|name| line.to_lowercase().contains(name));
    let denies: Vec<Decision> = parsed
        .iter()
        .map(|command| {
            claude_plugin::claude_command(scope, command)
                .unwrap_or_else(|| desk::check_command(scope, command, folder, steady))
        })
        .filter(|decision| *decision != Decision::Allow)
        .chain(check_user_only(scope, WideReading::powershell(line)))
        .chain(check_reserved(
            scope,
            Role::Desk,
            &powershell_keyword_commands(line),
        ))
        .chain(powershell_releases(scope, &parsed))
        .collect();
    blocking_first(scope, denies).unwrap_or(Decision::Allow)
}

/// A worker's PowerShell call: refused whole, so every command of a worker goes through the one reader the rules are
/// written for.
fn refuse_worker_powershell() -> Decision {
    Decision::deny(
        RuleId::WorkerPowershell,
        "workers run commands with the Bash tool, never PowerShell, so the guard reads one shell: run it from Bash, and a \
         Windows-only cmdlet as `powershell -NoProfile -Command '...'` from Bash",
    )
}

/// Whether `headwork update` runs with only `--dry-run`, `--json` and `--wait <minutes>`: what a worker of a project
/// that installs may run. `--to` (a chosen release, a rollback), `--dir` and `--after` stay the user's and the
/// user's.
fn plain_update(args: &[String]) -> bool {
    let Some(at) = args.iter().position(|arg| arg == "update") else {
        return false;
    };
    let mut rest = args.iter().skip(at + 1).map(String::as_str);
    while let Some(arg) = rest.next() {
        let minutes = match arg {
            "--dry-run" | "--json" => continue,
            "--wait" => rest.next(),
            other => other.strip_prefix("--wait="),
        };
        if !minutes.is_some_and(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
    }
    true
}

/// The arguments a command passes to the headwork CLI: those of `headwork` or `headworkw` under any path or extension, or
/// of `$HEADWORK_EXE` (the launcher's own program, quoted or not, with or without braces), or those after `--` of
/// `cargo run` (or its alias `cargo r`) that names the package or binary `headwork`, or names none (in the headwork
/// workspace that runs the one binary, headwork). `None` for anything else, `cargo run -p other` included.
pub(super) fn headwork_args(command: &SimpleCommand) -> Option<&[String]> {
    match command.program_name().as_str() {
        "headwork"
        | "headworkw"
        | "$headwork_exe"
        | "${headwork_exe}"
        | "$env:headwork_exe"
        | "${env:headwork_exe}" => Some(command.args()),
        "cargo" => cargo_run_args(command.args()),
        _ => None,
    }
}

/// Whether a command is `headwork wait ... --merge`, which merges a pull request as `gh pr merge` does.
pub(super) fn is_wait_merge(command: &SimpleCommand) -> bool {
    headwork_args(command).is_some_and(|args| {
        args.iter().any(|arg| arg == "--merge")
            && args
                .iter()
                .find(|arg| !arg.starts_with('-'))
                .is_some_and(|word| word == "wait")
    })
}

/// The arguments `cargo run` passes to the headwork binary: the words after `--`, or without one the words from the first
/// one after `run` that is neither an option of cargo's nor its value, as cargo passes trailing words on. Cargo's global
/// options before `run` are skipped with their values (`+toolchain`, `--color always`, `-C dir`, `--config k=v`,
/// `-Z flag`, `--lockfile-path p`, `--manifest-path p`). `None` unless the run names `headwork` (`-p`, `--package` or
/// `--bin`) or names no package, binary or example at all.
fn cargo_run_args(args: &[String]) -> Option<&[String]> {
    const GLOBAL_VALUED: &[&str] = &[
        "--color",
        "-C",
        "--config",
        "-Z",
        "--lockfile-path",
        "--manifest-path",
        "--explain",
    ];
    const VALUED: &[&str] = &[
        "-p",
        "--package",
        "--bin",
        "--example",
        "-F",
        "--features",
        "--target",
        "--profile",
        "--manifest-path",
        "-j",
        "--jobs",
        "--target-dir",
        "--color",
        "--config",
        "-Z",
        "--message-format",
        "--lockfile-path",
    ];
    let mut run = 0;
    while let Some(word) = args.get(run) {
        if GLOBAL_VALUED.contains(&word.as_str()) {
            run += 2;
        } else if word.starts_with('+') || word.starts_with('-') {
            run += 1;
        } else {
            break;
        }
    }
    if !args
        .get(run)
        .is_some_and(|word| matches!(word.as_str(), "run" | "r"))
    {
        return None;
    }
    let mut at = run + 1;
    let start = loop {
        match args.get(at).map(String::as_str) {
            Some("--") => break at + 1,
            Some(word) if VALUED.contains(&word) => at += 2,
            Some(word) if word.starts_with('-') => at += 1,
            None | Some(_) => break at,
        }
    };
    let before = args.get(..start.min(args.len())).unwrap_or_default();
    let named = before.windows(2).any(|pair| {
        matches!(pair, [flag, name]
            if matches!(flag.as_str(), "-p" | "--package" | "--bin") && name == "headwork")
    }) || before.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-pheadwork" | "--package=headwork" | "--bin=headwork"
        )
    });
    let unnamed = !before.iter().any(|arg| {
        matches!(arg.as_str(), "-p" | "--package" | "--bin" | "--example")
            || ["-p", "--package=", "--bin=", "--example="]
                .iter()
                .any(|flag| arg.starts_with(flag))
    });
    (named || unnamed).then(|| args.get(start..).unwrap_or_default())
}

/// A worker's git write against a folder outside its writable folders ([`git_folder`]; an unknown folder is allowed).
/// A fast-forward of the project's main checkout (`git pull --ff-only`, `git merge --ff-only origin/<branch>`) is allowed, as the ship
/// flow does after a merge, and so are `git worktree add` and `git worktree prune` there, and a write the worker's extra writable paths
/// allow ([`grants`]).
fn check_git_outside(
    scope: &Scope,
    command: &SimpleCommand,
    cwd: Option<&str>,
    sub: &str,
    args: &[String],
) -> GitPlace {
    if sub == "init" || !is_git_write(sub, args) {
        return GitPlace::Own;
    }
    let Some(folder) = git_folder(scope, command, cwd) else {
        return GitPlace::Own;
    };
    if scope.writable.iter().any(|root| folder.is_within(root)) {
        return GitPlace::Own;
    }
    let fast_forward = fast_forwards(sub, args);
    let worktree_upkeep = sub == "worktree"
        && match args.first().map(String::as_str) {
            Some("add") => !forces_a_branch(&args[1..]),
            Some("prune") => true,
            _ => false,
        };
    if (fast_forward || worktree_upkeep)
        && scope
            .main_checkout
            .as_ref()
            .is_some_and(|main| folder.is_within(main))
    {
        return GitPlace::Own;
    }
    let reason = match granted_git(&scope.extra_writable, &scope.places, &folder, sub, args) {
        GrantedGit::Allowed => return GitPlace::Granted,
        GrantedGit::Beyond(why) => format!(
            "`git {sub}` in {folder} reaches beyond the paths this task may write there: {why}; ask the user for anything else"
        ),
        GrantedGit::Unrelated => format!(
            "`git {sub}` would change {folder}, outside this task's folder ({}); change only your own worktree, or \
             ask the user{}",
            scope.cwd,
            if sub == "branch" && scope.main_checkout.as_ref() == Some(&folder) {
                "; your worktree shares the branches: run it there"
            } else {
                ""
            }
        ),
    };
    GitPlace::Refused(Decision::deny(RuleId::WorkerGitOutside, reason))
}

/// Whether a git write fast-forwards the checkout: `git pull --ff-only`, or `git merge --ff-only origin/<branch>`, which the
/// ship scripts run after fetching. A merge of a local branch or tag stays refused.
fn fast_forwards(sub: &str, args: &[String]) -> bool {
    let ff_only = args.iter().any(|arg| arg == "--ff-only");
    match sub {
        "pull" => ff_only,
        "merge" => {
            let refs = args
                .iter()
                .filter(|arg| !arg.starts_with('-'))
                .collect::<Vec<_>>();
            ff_only
                && !refs.is_empty()
                && refs.iter().all(|arg| arg.starts_with("origin/"))
                && args
                    .iter()
                    .filter(|arg| arg.starts_with('-'))
                    .all(|arg| matches!(arg.as_str(), "--ff-only" | "-q" | "--quiet"))
        }
        _ => false,
    }
}

/// Whether the arguments of a `git worktree add` carry `-f`, `--force` or `-B`, which can reset an existing branch or
/// take over a folder git holds.
fn forces_a_branch(args: &[String]) -> bool {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-b" | "--reason" => {
                words.next();
            }
            "--force" => return true,
            flag if flag.starts_with("--") => {}
            flag if flag.starts_with('-') && flag.contains(['f', 'B']) => return true,
            _ => {}
        }
    }
    false
}

/// Where a worker's git command acts.
#[derive(Debug)]
enum GitPlace {
    /// A read, a folder the guard cannot tell, the worker's own folders, or a fast-forward of its main checkout: the
    /// other git rules decide.
    Own,
    /// A repository holding paths the worker was granted outside its folder, within those grants: allowed whatever the
    /// branch, since such a notes repository is committed on its default branch by design.
    Granted,
    /// Outside its folders.
    Refused(Decision),
}

/// The folder a git command acts on: its working folder with each `-C` applied in turn, as git stacks them. `None`
/// when it cannot be told: an unknown working folder, or `--git-dir` and `--work-tree`.
pub(super) fn git_folder(
    scope: &Scope,
    command: &SimpleCommand,
    cwd: Option<&str>,
) -> Option<GuardPath> {
    let mut folder = scope.places.resolve(&scope.cwd, cwd?);
    let mut words = command.args().iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-C" => folder = scope.places.resolve(folder.as_str(), words.next()?),
            "-c" | "--namespace" => {
                words.next();
            }
            flag if flag.starts_with("--git-dir") || flag.starts_with("--work-tree") => {
                return None;
            }
            flag if flag.starts_with('-') => {}
            _ => break,
        }
    }
    Some(folder)
}

/// Whether a git subcommand with these arguments changes a repository; listings and reads do not.
pub(super) fn is_git_write(sub: &str, args: &[String]) -> bool {
    let has = |flags: &[&str]| args.iter().any(|arg| flags.contains(&arg.as_str()));
    let first = args.first().map(String::as_str);
    match sub {
        "branch" | "tag" => {
            let listing = has(REF_LIST_FLAGS) || (sub == "branch" && has(&["-a"]));
            has(REF_WRITE_FLAGS)
                || (sub == "tag" && has(TAG_WRITE_FLAGS))
                || (args.iter().any(|arg| !arg.starts_with('-')) && !listing)
        }
        "worktree" => first.is_some_and(|action| WORKTREE_WRITES.contains(&action)),
        "stash" => !matches!(first, Some("list" | "show")),
        sub => GIT_WRITES.contains(&sub),
    }
}

/// Decides a worker's push. A plain one ([`PushForm::only_adds`]) may name the default branch, in a repository the project
/// allows (any, when it lists none); a force or a deletion of it is refused, and so are a wide push from it and a push of
/// it to a remote other than `origin` whose repository is unknown. `--all` from a task branch names no branch and passes.
fn check_push(scope: &Scope, args: &[String], on_default: bool, branch_known: bool) -> Decision {
    let form = classify_push(args);
    let remote = form.positional.first().copied().unwrap_or("origin");
    let refspecs = form.positional.get(1..).unwrap_or_default();
    let targets_default = refspecs.iter().any(|spec| {
        let target = push_target(spec);
        is_default(scope, target) || (names_head(target) && on_default)
    });
    let reaches_default = targets_default || (refspecs.is_empty() && on_default);
    if reaches_default && (!form.only_adds() || form.may_hide_the_remote()) {
        return Decision::deny(
            RuleId::WorkerDefaultBranch,
            "only a plain push reaches the default branch: never force it, delete it or push it with `--all`, `--mirror`, \
             `--tags`, `--prune` or an option that takes a value (`-o`, `--repo`)",
        );
    }
    if let Some(denied) = check_forced_push(&form, branch_known) {
        return denied;
    }
    let repo = repo_from_url(remote).or_else(|| {
        scope
            .remotes
            .iter()
            .find(|(name, _)| name == remote)
            .map(|(_, repo)| repo.clone())
    });
    if reaches_default && repo.is_none() && remote != "origin" {
        return Decision::deny(
            RuleId::WorkerDefaultBranch,
            format!(
                "`{remote}` is no remote whose repository the guard can tell: push the default branch to `origin` only"
            ),
        );
    }
    if scope.allowed_repos.is_empty() {
        return Decision::Allow;
    }
    match repo {
        Some(repo)
            if !scope
                .allowed_repos
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&repo)) =>
        {
            Decision::deny(
                RuleId::WorkerPushRepo,
                format!(
                    "{repo} is not one of this project's repositories ({})",
                    scope.allowed_repos.join(", ")
                ),
            )
        }
        Some(_) | None => Decision::Allow,
    }
}

/// A push that rewrites a remote branch: a plain force or a `+refspec` is refused. `--force-with-lease` and
/// `--force-if-includes` may rewrite any branch that is not a default one ([`check_push`] refuses those first), with no
/// wide push ([`PushForm::wide`], a `*`, `:` or `:branch` refspec), no tag and no option that changes what is pushed. Without a
/// refspec, or with `HEAD`, the branch checked out names the target, so it must be known: a detached `HEAD` passes only
/// after the line's own switch to a branch or `git rebase --continue` (`branch_known`).
fn check_forced_push(form: &PushForm<'_>, branch_known: bool) -> Option<Decision> {
    match form.force {
        ForceKind::None => return None,
        ForceKind::Plain => {
            return Some(Decision::deny(
                RuleId::WorkerForcePush,
                "a plain force push is refused: after a rebase use `git push --force-with-lease`",
            ));
        }
        ForceKind::Lease => {}
    }
    let refspecs = form.positional.get(1..).unwrap_or_default();
    let wide = form.wide
        || refspecs.iter().any(|spec| {
            spec.starts_with(':')
                || spec.contains('*')
                || *spec == "tag"
                || push_target(spec).starts_with("tags/")
        });
    let needs_branch =
        refspecs.is_empty() || refspecs.iter().any(|spec| names_head(push_target(spec)));
    (wide || !form.plain_lease_options() || (needs_branch && !branch_known)).then(|| {
        Decision::deny(
            RuleId::WorkerForcePush,
            "a lease push rewrites the branches it names and no more: write it as \
             `git push --force-with-lease [origin] [HEAD|<branch>]`, with a branch checked out for `HEAD` or no refspec",
        )
    })
}

/// The branch a refspec writes on the remote: its destination, past `+`, `refs/` and `heads/`.
fn push_target(spec: &str) -> &str {
    let target = spec.rsplit(':').next().unwrap_or(spec);
    let target = target.trim_start_matches('+');
    let target = target.strip_prefix("refs/").unwrap_or(target);
    target.strip_prefix("heads/").unwrap_or(target)
}

/// Whether a push target stands for the branch checked out; `@` is git's short `HEAD`.
fn names_head(target: &str) -> bool {
    matches!(target, "HEAD" | "@")
}

fn is_default(scope: &Scope, branch: &str) -> bool {
    scope.default_branches.iter().any(|name| name == branch)
}

/// A git command line read past its global options.
#[derive(Debug)]
struct GitLine {
    /// The subcommand as written, which may be an alias.
    sub: String,
    /// The words after it.
    args: Vec<String>,
    /// It sets configuration: `-c`, `--config-env`, or a `GIT_CONFIG*` assignment the shell reader turned into `-c`.
    configured: bool,
}

/// The git subcommand and its arguments, past global options such as `-C <dir>` and `-c <key=value>`.
fn git_line(command: &SimpleCommand) -> Option<GitLine> {
    let mut args = command.args().iter();
    let mut configured = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config-env" => {
                configured = true;
                args.next();
            }
            "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--attr-source"
            | "--super-prefix" => {
                args.next();
            }
            flag if flag.starts_with("--config-env=") => configured = true,
            flag if flag.starts_with('-') => {}
            sub => {
                return Some(GitLine {
                    sub: sub.to_owned(),
                    args: args.cloned().collect(),
                    configured,
                });
            }
        }
    }
    None
}

/// The git subcommand and its arguments, past global options such as `-C <dir>` and `-c <key=value>`.
pub(super) fn git_subcommand(command: &SimpleCommand) -> Option<(String, Vec<String>)> {
    git_line(command).map(|line| (line.sub, line.args))
}

/// Git's own commands a worker runs; a subcommand outside this list may be an alias, which can run a push.
const GIT_BUILTINS: &[&str] = &[
    "add",
    "am",
    "apply",
    "bisect",
    "blame",
    "branch",
    "cat-file",
    "checkout",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "describe",
    "diff",
    "fetch",
    "for-each-ref",
    "format-patch",
    "gc",
    "grep",
    "init",
    "log",
    "ls-files",
    "ls-remote",
    "ls-tree",
    "merge",
    "merge-base",
    "mv",
    "notes",
    "pull",
    "push",
    "rebase",
    "reflog",
    "remote",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "shortlog",
    "show",
    "stash",
    "status",
    "submodule",
    "switch",
    "symbolic-ref",
    "tag",
    "update-ref",
    "worktree",
];

/// Whether a word of a forced push that decides its target cannot be read from the line: a variable or a substitution
/// (`$`, backticks, `<(...)`) in the remote, a refspec or an option. The expected commit of a lease
/// (`--force-with-lease=<ref>:<commit>`) decides no target.
fn hides_target(word: &str) -> bool {
    let decides = match word.split_once('=') {
        Some((name, value)) if name.starts_with("--force-w") => {
            value.split_once(':').map_or(value, |(branch, _)| branch)
        }
        _ => word,
    };
    decides.contains(['$', '`']) || decides.contains("<(")
}

/// Refuses, before any other git rule, the shapes in which a push cannot be read from the command line: a push, a
/// force or an unknown subcommand (an alias) together with configuration set on the line, and a forced push whose target
/// is [hidden](hides_target). `line` keeps its substitutions inside its words ([`whole_commands`]).
fn check_git_shape(line: &GitLine) -> Option<Decision> {
    let forces = line
        .args
        .iter()
        .any(|word| word.starts_with("--force") || word.starts_with('+'));
    let pushes = line.sub == "push";
    let alias = !GIT_BUILTINS.contains(&line.sub.as_str());
    if line.configured && (pushes || forces || alias) {
        return Some(Decision::deny(
            RuleId::WorkerForcePush,
            "a push, a force or an alias with `-c`, `--config-env` or `GIT_CONFIG*` settings is refused: settings can \
             change what is pushed; run it without them",
        ));
    }
    let rewrites = (pushes || alias)
        && (forces || (pushes && classify_push(&line.args).force != ForceKind::None));
    if rewrites
        && std::iter::once(&line.sub)
            .chain(&line.args)
            .any(|word| hides_target(word))
    {
        return Some(Decision::deny(
            RuleId::WorkerForcePush,
            "a forced push whose remote, refspec or option comes from a variable or `$(...)` is refused: write it out",
        ));
    }
    None
}

fn check_skill(scope: &Scope, role: Role, name: &str) -> Decision {
    let base = name.rsplit(':').next().unwrap_or(name);
    if role == Role::Console {
        return console::check_skill(base);
    }
    if role == Role::Desk {
        return desk::check_skill(scope, base);
    }
    if role == Role::Worker && scope.own_delivery && DELIVERY_SKILLS.contains(&base) {
        return Decision::deny(
            RuleId::WorkerGlobalSkill,
            format!(
                "this project delivers with its own command; do not use the global `{base}` skill"
            ),
        );
    }
    Decision::Allow
}

fn check_agent(
    scope: &Scope,
    role: Role,
    tool: &str,
    model: Option<&str>,
    reason: bool,
) -> Decision {
    let fable = model.is_some_and(|model| model.eq_ignore_ascii_case("fable"));
    if role == Role::Worker && fable && !scope.fable_allowed {
        return Decision::deny(
            RuleId::WorkerFable,
            format!(
                "{tool} with Fable needs the user's approval for this task; use opus, or ask with an `AskUserQuestion` headed \
                 `{ALLOW_HEADER}` that names `Fable` in backticks and offers an option starting with `Allow`"
            ),
        );
    }
    let opus = model.is_some_and(|model| {
        let model = model.to_ascii_lowercase();
        model == "opus" || model.starts_with("claude-opus")
    });
    if role == Role::Worker && opus && !reason && !scope.reviewer && tool != "Workflow" {
        return Decision::deny(
            RuleId::SubagentOpus,
            format!(
                "{tool} with Opus needs a reason; use sonnet (the default: omit `model`), or add a line \
                 `Opus because: <why>` to the prompt for architecture, security, concurrency, audits or plans"
            ),
        );
    }
    Decision::Allow
}

/// `owner/name` from a git remote URL: `git@github.com:owner/name.git`, `ssh://git@host/owner/name`, or
/// `https://host/owner/name.git`. `None` for a remote name or anything else.
#[must_use]
pub fn repo_from_url(url: &str) -> Option<String> {
    let path = if let Some((_, rest)) = url.split_once("://") {
        rest.split_once('/')?.1
    } else if let Some((user_host, rest)) = url.split_once(':') {
        if user_host.contains('/') || !user_host.contains('@') {
            return None;
        }
        rest
    } else {
        return None;
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.rsplit('/');
    let name = parts.next().filter(|name| !name.is_empty())?;
    let owner = parts.next().filter(|owner| !owner.is_empty())?;
    Some(format!("{owner}/{name}"))
}
