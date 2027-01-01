//! `headwork`: the command line of headwork.
//!
//! `board` and `log` read the store; `spawn` creates a task and runs the queue; `launch` is what a task's pane runs.
//! All read `$HEADWORK_HOME` (default `~/.headwork`).

mod render;
mod sandboxed;

use headwork_adapters::spawn::Logged;
use headwork_core::backlog::LoopChange;
use headwork_core::update::Version;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use headwork::home::Home;
use headwork::ops::answer::answer;
use headwork::ops::clean::{CleanOptions, clean};
use headwork::ops::close::{
    CloseReport, close, close_forced, close_own, finish_after, reap, self_exit_after,
};
use headwork::ops::console::{ConsoleHere, ConsoleOpened, ConsoleStart};
use headwork::ops::doctor::{Doctor, SystemProbe, doctor};
use headwork::ops::effort;
use headwork::ops::hook::{
    HookEnv, HookEvent, SINGLE_START, parse_input, release_facts, run_hook_within, scope_for,
};
use headwork::ops::hook_journal::{self, Unanswered};
use headwork::ops::identity::Identity;
use headwork::ops::install::{Stamp, install};
use headwork::ops::launch::{StartMode, exited};
use headwork::ops::mcp::{Server, serve_lines};
use headwork::ops::park::{ParkOptions, park};
use headwork::ops::prs::refresh_dependencies;
use headwork::ops::reap::{ReapOptions, reap as reap_processes};
use headwork::ops::relay::Relay;
use headwork::ops::release::{ReleaseEnv, ReleaseOptions, release, tell_error};
use headwork::ops::reload;
use headwork::ops::restart::RestartOptions;
use headwork::ops::resume::{self, ResumeOptions, TaskOutcome, resume};
use headwork::ops::sandbox::git_probe;
use headwork::ops::schedule::Schtasks;
use headwork::ops::shadow::shadow_report;
use headwork::ops::spawn::{Outcome, Pumped, SpawnRequest, pump};
use headwork::ops::standing::release_and_close;
use headwork::ops::tick::{StageTime, TickCache, TickEnv, tick_pass};
use headwork::ops::tick_lock::{self, Acquired};
use headwork::ops::tick_loop::{self, LoopOptions};
use headwork::ops::tick_wake;
use headwork::ops::update::{
    LOCK_WAIT, RestoreStore, SystemBuilds, SystemClock, ThisBuild, UpdateEnv, UpdateLock,
    UpdateOptions, after, update,
};
use headwork::ops::usage::{self, UsageOptions};
use headwork::ops::wait::Target as WaitTarget;
use headwork::ops::waiting::{CachedSlots, LiveSlots};
use headwork::ops::{Env, git_host, host_for, host_for_hook};
use headwork_adapters::disk::SystemDisks;
use headwork_adapters::git::Gh;
use headwork_adapters::release::Curl;
use headwork_core::backlog::TaskHolds;
use headwork_core::guard::{ToolCall, check_tool};
use headwork_core::tick_cadence::Pass;
use headwork_core::watch::Limits;
use headwork_core::{
    Actor, CloseMode, Config, ConsoleConfig, Decision, DeskConfig, Effort, FindingId, MergeMode,
    Model, PermissionMode, Platform, ProjectName, Role, Slug, TaskRequest,
};
use headwork_store::{AskId, EVENT_ITEM_TOOL_CALL, EventFilter, Store, TaskId};

/// Manages Claude Code sessions with hard rules in code.
#[derive(Debug, Parser)]
#[command(name = "headwork", version)]
struct Cli {
    /// Start despite a dispatch pause: this one command may create and start tasks while `headwork dispatch` is paused.
    #[arg(long, global = true)]
    despite_pause: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show projects, tasks, sessions, states and asks.
    Board {
        /// Include closed tasks.
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Print the six columns with their items and tasks.
        #[arg(long)]
        items: bool,
    },
    /// One line per top-level task, rolled up from its parts: working, needs you, in review, finished, failed.
    Status {
        /// Include closed tasks.
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show the event log, all of it or one task's.
    Log {
        /// A task, as `<project>-<slug>` or `<project>/<slug>`.
        name: Option<String>,
        /// Show at most this many of the newest events.
        #[arg(long, default_value_t = 50)]
        limit: u32,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Create a task and start it in its own pane when the project has room; otherwise it waits in the queue.
    Spawn(SpawnArgs),
    /// The dispatch pause: `status` (the default), `pause [--note N]`, `resume`. While paused nothing moves new work to in
    /// progress and nothing brings back stopped work; live tasks, their parts, reviews and jobs keep running.
    Dispatch {
        #[command(subcommand)]
        action: Option<DispatchAction>,
        /// Print JSON instead of text (`status`).
        #[arg(long)]
        json: bool,
    },
    /// Start every queued task that fits; with `--order`, put these queued tasks first, in this order.
    Queue {
        /// Task names, comma-separated.
        #[arg(long, value_delimiter = ',')]
        order: Vec<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Close a task: its session, pane, process tree and worktree, verified before it is marked closed. From a worker's
    /// own session it takes the checked path (merged or no pull request, report sent, nothing waiting on the user). The
    /// user's close of a standing session releases it (clears `keep`) and takes the checked path too.
    Close {
        /// A task, as `<project>-<slug>` or `<project>/<slug>`.
        name: String,
        /// Finish a task stuck in `closing` whose pull requests are all merged and that has no live job; a worktree the
        /// remove command refuses is kept on disk instead of blocking.
        #[arg(long)]
        force: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Answer an ask the tick raised (one no session's dialog takes, such as keeping or deleting a closing task's
    /// worktree) with one of its options, and carry the answer out.
    Answer {
        /// The ask's id, as `board` and the inbox show it.
        ask: i64,
        /// The option: its number from 1, or its whole text.
        choice: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// The comments the user left on tasks' pull requests: list them, or dismiss ones that should stop holding a worker.
    Comment {
        #[command(subcommand)]
        action: CommentAction,
    },
    /// Reconcile the store with reality: panes, processes, pull requests, worktrees, disks, stuck
    /// sessions and asks. Meant to run every few minutes from a scheduler.
    Tick {
        #[arg(long, conflicts_with = "uninstall", help = Platform::current().tick_install_help())]
        install: bool,
        #[arg(long, help = Platform::current().tick_uninstall_help())]
        uninstall: bool,
        /// Keep running the tick in this process, every `[tick] every_s` seconds, until stopped. Exits 75 when a newer
        /// build is installed or the store's schema is newer than this build knows.
        #[arg(long = "loop", conflicts_with_all = ["install", "uninstall", "json", "nudge"])]
        looping: bool,
        /// Stop the loop after this many runs.
        #[arg(long, requires = "looping", hide = true)]
        runs: Option<u64>,
        /// Seconds between loop runs instead of `[tick] every_s`.
        #[arg(long, requires = "looping", hide = true)]
        every_s: Option<u64>,
        /// Touch the nudge file: a running loop then runs its fast stages within one sleep slice.
        #[arg(long, conflicts_with_all = ["install", "uninstall", "looping", "json"])]
        nudge: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Prepare for a restart: every session writes a recap, registered jobs stop at a checkpoint, the panes close.
    Park {
        /// Seconds to wait for recaps and checkpoints before forcing what is left.
        #[arg(long, default_value_t = 300)]
        deadline: u64,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Restart headwork in full: park every session and job, stop the tick processes, name what holds a
    /// task folder, start the tick again and resume what was parked.
    Restart {
        /// Seconds the park waits for recaps and checkpoints before forcing what is left.
        #[arg(long, default_value_t = 300)]
        deadline: u64,
        /// Seconds the resume waits for the terminal host to answer.
        #[arg(long, default_value_t = 120)]
        wait: u64,
        /// Run in this process, never detached: the detached run itself.
        #[arg(long, hide = true)]
        here: bool,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// After a restart: reopen parked sessions with their recaps, restart jobs, write a summary.
    Resume {
        /// Started by a logon task: sessions interrupted by a crash are left to the user, who is asked.
        #[arg(long)]
        logon: bool,
        /// Seconds to wait for the terminal host to answer.
        #[arg(long, default_value_t = 0)]
        wait: u64,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List the registered jobs that are not over.
    Jobs {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Act on one registered job.
    Job {
        #[command(subcommand)]
        action: JobAction,
    },
    /// Set the title of every live worker pane (or one task's) from its model and effort.
    Retitle {
        /// A task, as `<project>-<slug>` or `<project>/<slug>`; every live task when absent.
        name: Option<String>,
    },
    /// Mark the results of a finished item read (an epic's children with it), or every unread result with `--all`.
    Read {
        /// The item's id; with `--all` none.
        #[arg(
            value_name = "ID",
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        id: Option<i64>,
        /// Mark every unread result read.
        #[arg(long)]
        all: bool,
    },
    /// Mark the results of a finished item unread again.
    Unread {
        /// The item's id.
        id: i64,
    },
    /// Show what waits on the user: asks, backlog items due, migration notes, pull requests, standing findings.
    Digest {
        /// Print the digest as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Write one Markdown file with the board and the backlog, to share. Read only.
    Snapshot {
        /// The file to write, or a folder to put the stamped file in; default `<home>/snapshots/<YYYY-MM-DD-HHMMSS>.md`.
        #[arg(long = "out", value_name = "PATH", conflicts_with = "stdout")]
        out: Option<PathBuf>,
        /// Print the Markdown instead of writing a file.
        #[arg(long, conflicts_with = "json")]
        stdout: bool,
        /// Include closed tasks on the board.
        #[arg(long)]
        all: bool,
        /// Print `{ path, bytes }` as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect a review.
    Review {
        #[command(subcommand)]
        action: ReviewAction,
    },
    /// Show a task's newest recap; with `--write`, store your own session's recap (the CLI fallback of the `recap` tool).
    Recap {
        /// A task, as `<project>-<slug>` or `<project>/<slug>`; not with `--write`, which writes the caller's own.
        #[arg(required_unless_present = "write", conflicts_with = "write")]
        name: Option<String>,
        /// The recap text, or `-` to read it from standard input.
        #[arg(long, allow_hyphen_values = true)]
        write: Option<String>,
    },
    /// Report progress for your own task (the CLI fallback of the `report` tool, for a session whose MCP server is
    /// unreachable).
    Report {
        /// One of `progress`, `review`, `blocked` or `done`, as the `report` tool takes.
        #[arg(long)]
        status: String,
        /// What happened.
        #[arg(long, allow_hyphen_values = true)]
        summary: String,
        /// A link to show with the report; repeat for more.
        #[arg(long = "link")]
        links: Vec<String>,
        /// The pull request URL; required for status `review`.
        #[arg(long)]
        pr: Option<String>,
    },
    /// Finish closing a task once a process is gone: what a closing launcher leaves behind.
    #[command(hide = true)]
    Finish {
        /// The task's id.
        #[arg(long)]
        task: i64,
        /// Wait for this process to end first.
        #[arg(long)]
        wait_pid: u32,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// The detached closer of a self-close: once the closing command `after` is gone, ask the session to exit (the
    /// exit ladder), and end its `claude` only when it stays. Every later build must keep accepting it.
    #[command(hide = true)]
    SelfExit {
        /// The task's id.
        #[arg(long)]
        task: i64,
        /// The Claude session id.
        #[arg(long)]
        session: String,
        /// The self-closing command's process, waited for first.
        #[arg(long)]
        after: u32,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// Answer a Claude Code hook: the plugin's hooks run this with the event's JSON on stdin.
    #[command(hide = true)]
    Hook {
        /// The event: session-start, session-rules, session-context, user-prompt-submit, pre-tool-use, post-tool-use, stop
        /// or session-end.
        event: HookEvent,
        /// `session-start` only: `session-rules` and `session-context` run beside it.
        #[arg(long)]
        split: bool,
    },
    /// Tell headwork that this session's headwork tools are missing: logs an `mcp-probe` event with `ok` false for the
    /// session named by `HEADWORK_SESSION`.
    #[command(hide = true)]
    McpMissing,
    /// Serve the MCP tools of the calling session over stdio: the plugin's `.mcp.json` runs this. It relays to an
    /// inner server and restarts that one when a new build is installed.
    #[command(hide = true)]
    Mcp {
        /// Be the server itself, not the relay; every later build must keep this flag.
        #[arg(long)]
        serve: bool,
    },
    /// Record that a session's `claude` exited: what a launcher has the installed build do.
    #[command(hide = true)]
    Exited {
        /// The Claude session id.
        #[arg(long)]
        session: String,
        /// The session's task, absent for a session without one.
        #[arg(long)]
        task: Option<i64>,
        /// The exit code of `claude`.
        #[arg(long, allow_negative_numbers = true)]
        code: Option<i32>,
        /// The launcher, which a closing task's finisher waits for.
        #[arg(long)]
        launcher_pid: u32,
        /// The headwork home.
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// Install this build as `headwork` in a folder on PATH, safely while the old one runs, and say which running
    /// sessions pick it up by themselves.
    Install {
        /// The folder.
        #[arg(long, default_value = headwork::ops::update::DEFAULT_DIR)]
        dir: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Install headwork's newest release from GitHub, smoke-tested against a copy of the store first; one update runs
    /// at a time.
    Update {
        /// Print the decision and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Ask GitHub once a minute, for up to this many minutes, until a release newer than the installed build appears.
        #[arg(long, value_name = "MINUTES", conflicts_with = "to")]
        wait: Option<u64>,
        /// Install this release (such as v2026.12.10.1), newer or older; refused when it knows an older store schema,
        /// unless `--restore-store` puts back a store copy it can open.
        #[arg(long, value_name = "TAG", value_parser = parse_tag)]
        to: Option<Version>,
        /// With `--to`: roll back across a migration. Needs `headwork park` first. Puts back the newest store copy the
        /// release can open, or the copy named (a path, or a file name in the backup folders); the replaced store is kept.
        #[arg(long, value_name = "COPY", num_args = 0..=1, default_missing_value = "", requires = "to", conflicts_with = "wait")]
        restore_store: Option<PathBuf>,
        /// The folder holding the installed `headwork`.
        #[arg(long, default_value = headwork::ops::update::DEFAULT_DIR)]
        dir: String,
        /// Finish an update as the newly installed build: the version line of the build it replaced.
        #[arg(long, hide = true, value_name = "OLD VERSION", conflicts_with_all = ["dry_run", "wait", "to"])]
        after: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Release headwork from the newest commit of master, then update this machine: waits for a green gate, dispatches the
    /// release workflow, follows it to its end and notifies you (`docs/autoupdate.md`).
    Release {
        /// Release only; leave this machine on its build.
        #[arg(long)]
        no_update: bool,
        /// Print the decision and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// The session kind the `release` tool ran for.
        #[arg(long, hide = true, default_value = "user", value_name = "ACTOR")]
        by: Actor,
        /// The worker's task the `release` tool ran for.
        #[arg(long, hide = true, value_name = "ID")]
        task: Option<i64>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Act on review flows: the graphs of reviewers a review runs (`docs/review-flows.md`).
    Flow {
        #[command(subcommand)]
        action: FlowAction,
    },
    /// Migration notes: what a change asks of this machine, read from each repository's default branch on GitHub
    /// (`docs/migrations.md`).
    Migrate {
        #[command(subcommand)]
        action: MigrateAction,
    },
    /// The backlog list kept in the store and exported to `backlog.md` (`docs/backlog.md`): list, add, done, reopen, edit, import,
    /// export.
    Backlog(BacklogArgs),
    /// The hand-written `~/.headwork/config.toml`: validate it, show it with where each key comes from, print the reference.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Register, unregister and list the projects in `~/.headwork/config.toml` (`docs/operations.md`).
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Machine-wide CPU and GPU gates: run a heavy command holding a slot, or list the slots
    /// (`docs/decisions/2026-11-26-gates-in-headwork.md`).
    Gate {
        #[command(subcommand)]
        action: GateAction,
    },
    /// The zj-radar sidebar of the Zellij sessions (`[machine] zellij_sidebar`, `docs/zellij.md`, "Sidebar").
    Sidebar {
        #[command(subcommand)]
        action: SidebarAction,
    },
    /// Block until an event happens, so that a background run of it wakes the session that started it: a pull request
    /// merged, a pull request's checks settled, a review no longer worked, a job over, or every pull request of a task
    /// merged. Exits 0 when it happened, 1 on timeout, 2 when it cannot tell, 3 when a comment of the
    /// user's on the pull request arrived (printed; answer it with `pr_reply`, then wait again), 4 (with `--merge`)
    /// when a check failed or the branches conflict
    /// (`docs/operations.md`, "Waiting in the background").
    Wait(WaitArgs),
    /// Print the release notes (`docs/release-notes.md`) for the pull requests merged since `<from-tag>`: the backlog
    /// items they delivered, migrations, breaking changes, and the pull requests no item owns.
    ReleaseNotes {
        /// The previous release tag; the range starts after it.
        from_tag: String,
        /// The end of the range: a tag, branch or commit.
        #[arg(long, default_value = "origin/master")]
        to: String,
        /// Read items from no store: the pull requests and their `i<id>-`, `item-<id>-` or `e<epic>-<id>-` branch names only.
        #[arg(long)]
        no_store: bool,
    },
    /// Put a daily copy of the store back as `state.db` (`docs/store-backup.md`); with no copy named, list the copies.
    /// Stop headwork sessions and the tick first. The replaced store is kept beside it as `state.db.before-restore-*`.
    Restore {
        /// A copy to restore: a file name from the list, or a path.
        copy: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Open the console, a Claude session for steering headwork through its tools, in a host pane (`headwork console`
    /// workspace, one tab each); a live console is focused unless `--new` starts another (docs/operations.md, "The console").
    Console {
        /// The model; `[console] model` in config.toml when absent, else haiku.
        #[arg(long, value_parser = one_of::<Model>())]
        model: Option<Model>,
        /// The effort; `[console] effort` in config.toml when absent, else medium.
        #[arg(long, value_parser = one_of::<Effort>())]
        effort: Option<Effort>,
        /// Run the console in this terminal instead of a host pane; with a live console, name it and start none.
        #[arg(long)]
        here: bool,
        /// Continue the newest ended console conversation instead of starting a new one.
        #[arg(long = "continue")]
        resume: bool,
        /// Start another console in its own tab even while one runs, instead of focusing the newest.
        #[arg(long = "new")]
        new: bool,
        /// Run the console in this project's main checkout instead of `<home>/console/`.
        #[arg(long)]
        project: Option<String>,
        /// Print JSON instead of text (not with --here).
        #[arg(long, conflicts_with = "here")]
        json: bool,
        #[command(flatten)]
        control: ControlArgs,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
        /// The host workspace the pane was opened in, for the console to record.
        #[arg(long, hide = true, requires = "here")]
        workspace: Option<String>,
        /// The tab title the pane was opened with, for the console to record.
        #[arg(long, hide = true, requires = "here")]
        name: Option<String>,
    },
    /// The one entry point over the desk and the console: focus the newest live ones or open the missing ones, print what
    /// runs and what waits on you, and on Zellij with project sessions make this terminal the `headwork-control`
    /// session (docs/operations.md, "Control").
    Control {
        /// Open a fresh desk and a fresh console even while some run.
        #[arg(long = "new")]
        new: bool,
        /// Do not attach this terminal to the `headwork-control` session at the end.
        #[arg(long)]
        no_attach: bool,
        /// Print JSON instead of text; never attaches.
        #[arg(long)]
        json: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
        #[command(subcommand)]
        action: Option<ControlAction>,
    },
    /// The same as `control --new`: open a desk and a console together, each its own session in its own tab.
    #[command(hide = true)]
    Start {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
    },
    /// Open the desk, a general Claude session for work across the projects and the machine (no task, no worktree), in a
    /// host pane (`headwork desk` workspace, one tab each); every call starts a new desk, `--focus` focuses the newest
    /// live one instead (docs/operations.md, "The desk").
    Desk {
        /// The model; `[desk] model` in config.toml when absent, else opus.
        #[arg(long, value_parser = one_of::<Model>())]
        model: Option<Model>,
        /// The effort; `[desk] effort` in config.toml when absent, else high.
        #[arg(long, value_parser = one_of::<Effort>())]
        effort: Option<Effort>,
        /// Run the desk in this terminal instead of a host pane; with `--focus` and a live desk, name it and start none.
        #[arg(long)]
        here: bool,
        /// Continue the newest ended desk conversation instead of starting a new one.
        #[arg(long = "continue")]
        resume: bool,
        /// Start a new desk in its own tab: the default, accepted for older callers.
        #[arg(long = "new", conflicts_with = "focus")]
        new: bool,
        /// Focus the newest live desk (the one in `--project`'s checkout with a project) and start none; starts one when none runs.
        #[arg(long)]
        focus: bool,
        /// Run the desk in this project's main checkout instead of `<home>/desk/`.
        #[arg(long)]
        project: Option<String>,
        /// Print JSON instead of text (not with --here).
        #[arg(long, conflicts_with = "here")]
        json: bool,
        #[command(flatten)]
        control: ControlArgs,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
        /// The host workspace the pane was opened in, for the desk to record.
        #[arg(long, hide = true, requires = "here")]
        workspace: Option<String>,
        /// The tab title the pane was opened with, for the desk to record.
        #[arg(long, hide = true, requires = "here")]
        name: Option<String>,
    },
    /// Check the install: binary, config, store, host, gh, claude, plugin, hooks, disk. Exits 1 on a problem.
    Doctor {
        /// The Claude config folder.
        #[arg(long)]
        claude_dir: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Remove the worktrees of merged and closed tasks through the project's own remove command, and Claude Code
    /// agent worktrees in main checkouts whose agent is gone and whose work landed; list the ones left and why.
    /// A worktree a close kept goes through plain git instead, its uncommitted files saved first under the local tag
    /// `backup/<slug>-work`; a folder git forgot is deleted when it equals its backup or branch commit.
    Clean {
        /// Print the plan and change nothing.
        #[arg(long)]
        dry_run: bool,
        /// Also run plain `git gc` in each main checkout where no main-only job or task runs.
        #[arg(long)]
        gc: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// End what ended sessions left running (the processes their launcher and `claude` started) and orphaned `tail`
    /// and `bash` idle for over 10 minutes. Never `claude`, `me-studio`, `headwork` or a registered job, nor what they
    /// started.
    Reap {
        /// Print what would be ended and end nothing.
        #[arg(long)]
        dry_run: bool,
        /// Also judge the sessions that ended within the settle window; the eval runner's hygiene check.
        #[arg(long, hide = true, requires = "dry_run")]
        just_ended: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show, set or clear the WIP limits of the board's columns (`docs/decisions/2026-12-10-column-wip-limits.md`).
    Limit {
        /// Print JSON instead of text (for `show`).
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: Option<LimitAction>,
    },
    /// The would-deny events the hooks logged in shadow mode, by rule id.
    ShadowReport {
        /// Only events at or after this time: an RFC 3339 date and time, a date `YYYY-MM-DD`, or a span back from now
        /// such as `90m`, `24h`, `7d`.
        #[arg(long)]
        since: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Tokens spent by every Claude session, read from Claude Code's transcripts: one line per group, a column per token
    /// type. Reads the transcripts changed since the last read first.
    Usage {
        /// Group by: project, task, kind, model, effort, role, agent, folder, day, session or delegation (main session against
        /// subagents per role).
        #[arg(long, default_value = "task")]
        by: String,
        /// Only responses at or after this time: an RFC 3339 date and time, a date `YYYY-MM-DD`, or a span back from now
        /// such as `24h`, `7d`.
        #[arg(long)]
        since: Option<String>,
        /// Only this task and its parts, as `<project>-<slug>` or `<project>/<slug>`.
        #[arg(long)]
        task: Option<String>,
        /// Break sessions headwork did not start down like the others, instead of one `unmanaged` line.
        #[arg(long)]
        unmanaged: bool,
        /// Read every transcript on disk from its start (safe to repeat: each response is stored once).
        #[arg(long)]
        backfill: bool,
        /// Report what is stored without reading the transcripts first.
        #[arg(long, conflicts_with = "backfill")]
        no_read: bool,
        /// List what transcripts cannot show, so the totals are not read as complete.
        #[arg(long)]
        gaps: bool,
        /// List the quiet gaps of 30 min or more on worker sessions instead of tokens (`--since` defaults to 7d): what let
        /// the stop through and what ended the gap; gaps with an ask open, a live wait, background work or a job are left out,
        /// and so are review parts and standing sessions.
        #[arg(long, conflicts_with_all = ["backfill", "gaps", "unmanaged", "task"])]
        stalls: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Headwork's leverage per project and ISO week: items merged and the share with no touch, touches and asks per item,
    /// quiet hours, lost tasks and sessions, the share of spend in sessions headwork did not start, the estimate per item
    /// and the Opus share of worker subagent cost (`docs/numbers.md`).
    Numbers {
        /// The start of the window, snapped back to the Monday of its week: an RFC 3339 date and time, a date
        /// `YYYY-MM-DD`, or a span back from now such as `30d`. Defaults to 2026-11-14, the baseline.
        #[arg(long)]
        since: Option<String>,
        /// Report what is stored without reading the transcripts first.
        #[arg(long)]
        no_read: bool,
        /// Store the last finished week as a note output on this backlog item, titled with this machine's name, so each
        /// machine reports on the same ticket.
        #[arg(long, value_name = "ITEM")]
        record: Option<i64>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Check the hard rules by hand.
    Rule {
        #[command(subcommand)]
        action: RuleAction,
    },
    /// Throwaway sandbox homes to run a dev build against, under the checkout's `target/headwork-dev/` (`docs/operations.md`,
    /// "Sandbox homes").
    Dev {
        #[command(subcommand)]
        action: DevAction,
    },
    /// Eval homes, where the evaluation suite runs the real lifecycle over projects of its own, under the checkout's
    /// `target/headwork-eval/` (`docs/operations.md`, "Eval homes").
    Eval {
        #[command(subcommand)]
        action: EvalAction,
    },
    /// Run a task's session: the program each pane runs.
    Launch {
        /// The task's id.
        #[arg(long)]
        task: i64,
        /// The session the pane was opened for; a start that was given up since is refused.
        #[arg(long)]
        session: String,
        /// Start from the brief and the recap.
        #[arg(long)]
        fresh: bool,
        /// The session was cut off by a crash, not parked.
        #[arg(long)]
        crash: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long)]
        home: Option<PathBuf>,
    },
}

/// What `dev` does.
#[derive(Debug, Subcommand)]
enum DevAction {
    /// Make the sandbox home `<checkout>/target/headwork-dev/<name>`: a config with two demo projects, a migrated store
    /// and the demo data; print the home and how to point `HEADWORK_HOME` at it.
    Init {
        /// The home's name, kebab-case.
        name: String,
        /// Leave the store empty: no demo data.
        #[arg(long)]
        empty: bool,
        /// Replace a home of that name that holds anything.
        #[arg(long)]
        force: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// The tier of an eval run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum EvalTier {
    Fake,
    Live,
}

/// The arguments of `eval run`.
#[derive(Debug, clap::Args)]
struct EvalRunArgs {
    /// Only these cases of `evals/cases/`, comma-separated; all of them when absent.
    #[arg(long, value_delimiter = ',')]
    cases: Vec<String>,
    /// The headwork under test; this program when absent.
    #[arg(long)]
    binary: Option<PathBuf>,
    /// The fake claude; `fake-claude` beside this program when absent.
    #[arg(long)]
    fake_claude: Option<PathBuf>,
    /// Which claude plays the sessions: the fake one, or with `live` the real one, which costs money and logs in with the
    /// token of `~/.headwork/claude-eval-token`.
    #[arg(long, value_enum, default_value_t = EvalTier::Fake)]
    tier: EvalTier,
    /// Runs of each case.
    #[arg(short = 'k', default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    /// Compare with the baseline in this file.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Write these runs as a baseline to this file.
    #[arg(long)]
    save_baseline: Option<PathBuf>,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

/// The arguments of `eval baseline`.
#[derive(Debug, clap::Args)]
struct EvalBaselineArgs {
    /// The release, such as `v2027.01.05.1`.
    #[arg(long, value_parser = parse_tag)]
    release: Version,
    /// Only these cases of `evals/cases/`, comma-separated; all of them when absent.
    #[arg(long, value_delimiter = ',')]
    cases: Vec<String>,
    /// Runs of each case.
    #[arg(short = 'k', default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    runs: u32,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

/// What `eval` does.
#[derive(Debug, Subcommand)]
enum EvalAction {
    /// Play the checkout's cases through the real lifecycle in fresh eval homes and score them; exit 1 on a failed run or
    /// a regression against `--baseline` (`docs/evals.md`).
    Run(EvalRunArgs),
    /// Play the live tier with a release's own program and store the result as that release's baseline, which a later
    /// `eval run --tier live` compares with. It costs money (`docs/evals.md`).
    Baseline(EvalBaselineArgs),
    /// Say that this program has a live eval tier: what `eval baseline` asks a release before paying for it.
    #[command(hide = true)]
    Support,
    /// Answer the dialog of a session of a live eval home: the hook its plugin runs beside headwork's own, with the
    /// event's JSON on stdin.
    #[command(hide = true)]
    AnswerDialog,
    /// Make the eval home `<checkout>/target/headwork-eval/<name>`: a config with no projects and an empty store; print the
    /// home and its terminal session.
    Init {
        /// The home's name, kebab-case.
        name: String,
        /// Replace a home of that name that holds anything; the processes its store recorded are ended first.
        #[arg(long)]
        force: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `job` does.
#[derive(Debug, Subcommand)]
enum JobAction {
    /// Run a job and hold every process it starts, for headwork's own use on Windows.
    #[command(hide = true)]
    Hold {
        /// What the names of the files a stop and its holder talk through begin with.
        #[arg(long)]
        files: PathBuf,
        /// The gate the command runs under.
        #[arg(long, value_parser = one_of::<headwork_core::gate::GateClass>())]
        gate: Option<headwork_core::gate::GateClass>,
        /// The command and its arguments, after `--`.
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<std::ffi::OsString>,
    },
    /// Start a parked job again with its stored command line, also one its session stopped on purpose.
    Start {
        /// The job's id, as `headwork jobs` lists it.
        id: i64,
    },
    /// Mark a job over without touching any process, for a job whose process ended unseen or whose pid another
    /// program now holds.
    Forget {
        /// The job's id, as `headwork jobs` lists it.
        id: i64,
        /// Why it is over; recorded in the job's note and the event log.
        #[arg(long)]
        reason: String,
    },
}

/// What `review` does.
#[derive(Debug, Subcommand)]
enum ReviewAction {
    /// Per level: the reviews, their tokens, the important findings fixed and how many of those were on pull requests whose
    /// checks were already green. Every review in the window is listed under the totals.
    Yield {
        /// Only reviews asked for since then: a span back from now (`7d`, `24h`), a date or an RFC 3339 time.
        #[arg(long)]
        since: Option<String>,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List a review's findings with the history of each resolution.
    Show {
        /// The review's id.
        review: i64,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Drop findings that still need an answer (open, rejected fix, kept, disputed, asked) of open reviews, as the user.
    Drop {
        /// The findings' numbers (see `review show`).
        #[arg(required = true)]
        findings: Vec<i64>,
        /// Why; stored on the history of each finding.
        #[arg(long)]
        note: String,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
    /// End an open review as the user: its unanswered findings are dropped and the review finishes.
    End {
        /// The review's id.
        review: i64,
        /// Why; stored on the history of each dropped finding.
        #[arg(long)]
        note: String,
        /// Print as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// What `limit` does besides showing.
#[derive(Debug, Subcommand)]
enum LimitAction {
    /// Show every column with its count and limit.
    Show,
    /// Set the limit of a column.
    Set {
        /// `analyze`, `todo`, `in_progress`, `needs_you`, `on_hold`, `paused` or `standing`.
        column: headwork_core::wip::ColumnKey,
        /// The most cards the column may hold; at least 1.
        limit: std::num::NonZeroU32,
    },
    /// Remove the limit of a column.
    Clear {
        /// `analyze`, `todo`, `in_progress`, `needs_you`, `on_hold`, `paused` or `standing`.
        column: headwork_core::wip::ColumnKey,
    },
}

#[derive(Debug, Subcommand)]
enum SidebarAction {
    /// Download the pinned plugin, check its SHA-256 and write it and its layout under `<home>/zellij/`. Safe to run
    /// again. It grants the plugin no permission: that is done in the sidebar.
    Install,
}

/// What `gate` does.
#[derive(Debug, Subcommand)]
enum GateAction {
    /// Wait for a slot of the class, run the command holding it, give it back, and exit with the command's code.
    Run {
        /// `cpu` or `gpu`.
        #[arg(value_parser = one_of::<headwork_core::gate::GateClass>())]
        class: headwork_core::gate::GateClass,
        /// Run a render in the `gpu` class anyway; that class is for training and renders hold a `cpu` slot.
        #[arg(long)]
        force: bool,
        /// The command and its arguments, after `--`.
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<std::ffi::OsString>,
    },
    /// List each class: count, holders (task, command, age, stale), waiters.
    Status {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// A value parser that lists the spellings of a closed set in `--help` and in the error for a bad word.
fn one_of<T>() -> impl clap::builder::TypedValueParser<Value = T>
where
    T: headwork_core::Words
        + std::str::FromStr<Err = headwork_core::UnknownWord>
        + Clone
        + Send
        + Sync
        + 'static,
{
    use clap::builder::TypedValueParser;
    clap::builder::PossibleValuesParser::new(T::WORDS).try_map(|word| word.parse::<T>())
}

/// What `flow` does.
#[derive(Debug, Subcommand)]
enum FlowAction {
    /// Validate every flow, or one: ids unique, the graph acyclic, prompts present, models allowed, levels 1 to 3
    /// defined. Exits 1 on a problem.
    Check {
        /// One flow's name; every flow when absent.
        name: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// How `migrate mark` records a note.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum SettledArg {
    /// Done by hand.
    Applied,
    /// Left out on purpose.
    Skipped,
}

impl From<SettledArg> for headwork_core::migrate::Settled {
    fn from(arg: SettledArg) -> Self {
        match arg {
            SettledArg::Applied => Self::Applied,
            SettledArg::Skipped => Self::Skipped,
        }
    }
}

/// The arguments of `backlog`: a subcommand, or the filters of `backlog list` when there is none.
#[derive(Debug, clap::Args)]
struct BacklogArgs {
    #[command(subcommand)]
    action: Option<BacklogAction>,
    #[command(flatten)]
    list: BacklogListArgs,
}

/// The improvement loop `backlog add` and `backlog edit` name.
#[derive(Debug, Clone, clap::Args)]
struct LoopArgs {
    /// Make the item's task an improvement loop towards this goal, a standing session (`keep`); on an edit `off` ends the
    /// loop and its `keep`. Only the user's own flag.
    #[arg(long = "loop", value_name = "GOAL")]
    goal: Option<String>,
    /// The most cycles the loop runs; no limit when absent.
    #[arg(long = "loop-max-cycles", value_name = "N", requires = "goal")]
    max_cycles: Option<u32>,
    /// The command that prints the number the loop lowers.
    #[arg(long = "loop-metric", value_name = "COMMAND", requires = "goal")]
    metric: Option<String>,
}

impl LoopArgs {
    fn change(&self) -> Result<LoopChange> {
        Ok(LoopChange::from_fields(
            self.goal.as_deref(),
            self.max_cycles,
            self.metric.as_deref(),
        )?)
    }
}

/// What `backlog list` shows.
#[derive(Debug, Clone, clap::Args)]
struct BacklogListArgs {
    /// Only this project.
    #[arg(long)]
    project: Option<String>,
    /// Only items for this owner: `user` or `agent`.
    #[arg(long, value_parser = one_of::<headwork_core::backlog::BacklogOwner>())]
    owner: Option<headwork_core::backlog::BacklogOwner>,
    /// `open` (the default: `backlog`, `in_progress` and `blocked`), `backlog`, `in_progress`, `blocked`, `done`, `cancelled` or
    /// `all`.
    #[arg(long, value_parser = ["open", "backlog", "in_progress", "blocked", "done", "cancelled", "all"])]
    status: Option<String>,
    /// Only the children of this epic (its id).
    #[arg(long, value_name = "ID")]
    epic: Option<i64>,
    /// Only the done items whose result waits unread, whatever `--status` says.
    #[arg(long)]
    unread: bool,
    /// Only the items the user said go to.
    #[arg(long)]
    go: bool,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

/// What `backlog output` does.
#[derive(Debug, Subcommand)]
enum OutputAction {
    /// Store an output on an item; a new one with the same kind and path (or title) replaces the older one.
    Add {
        /// The item's id.
        id: i64,
        /// `report`, `plan`, `decision`, `preview`, `render`, `note`, `pr_summary`, `review_summary` or `link`.
        #[arg(long)]
        kind: String,
        /// One line.
        #[arg(long)]
        title: String,
        /// The text; without it a text kind reads `--path`.
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// A file to read the text from.
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// The file it points at, or exports its body to (under `[hooks] brief_writable`).
        #[arg(long)]
        path: Option<String>,
        /// The URL it points at.
        #[arg(long)]
        url: Option<String>,
        /// Free facts, a JSON object.
        #[arg(long)]
        meta: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Link the notes files that item texts name, and the `Writes:` files of old explorations, to their items as outputs.
    Backfill {
        /// Store them; without it only list what would be stored.
        #[arg(long)]
        apply: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// List an item's outputs: current, replaced, and an epic's children's.
    List {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `backlog` does.
#[derive(Debug, Subcommand)]
enum BacklogAction {
    /// List items, open ones by default.
    List(BacklogListArgs),
    /// Show one item's ticket page: fields, links, tasks, pull requests, reviews, asks, recaps and reports.
    Show {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// The outputs stored on an item: reports, plans, notes, links.
    Output {
        /// What to do with them.
        #[command(subcommand)]
        action: OutputAction,
    },
    /// Add an item, last.
    Add {
        /// The area heading, such as `me-sim` or `Setup`.
        project: String,
        /// The item text; starting with `For you` makes it the user's.
        text: String,
        /// A short title, at most 70 characters; taken from the first clause of the text when absent.
        #[arg(long)]
        title: Option<String>,
        /// The item's plan brief, at most 20000 characters; the item's `text` stays short.
        #[arg(long, conflicts_with = "brief_file")]
        brief: Option<String>,
        /// A file holding the plan brief, as `--brief`.
        #[arg(long, value_name = "FILE")]
        brief_file: Option<PathBuf>,
        /// A subheading under the project.
        #[arg(long)]
        section: Option<String>,
        /// Who acts: `user` or `agent`; the user when the text starts with `For you`.
        #[arg(long, value_parser = one_of::<headwork_core::backlog::BacklogOwner>())]
        owner: Option<headwork_core::backlog::BacklogOwner>,
        /// The first day it may start, `YYYY-MM-DD`.
        #[arg(long, value_name = "DATE")]
        not_before: Option<headwork_core::backlog::BacklogDate>,
        /// The day it is due, `YYYY-MM-DD`.
        #[arg(long, value_name = "DATE")]
        due: Option<headwork_core::backlog::BacklogDate>,
        /// A sub-bullet under the item; repeatable.
        #[arg(long = "note", value_name = "NOTE")]
        notes: Vec<String>,
        /// An item this one waits for; repeatable. The new item is blocked until each is done.
        #[arg(long = "after", value_name = "ID")]
        after: Vec<i64>,
        /// Add an epic, which groups items one level deep, instead of an item.
        #[arg(long, conflicts_with = "parent")]
        epic: bool,
        /// Add the item as a child of this epic (its id).
        #[arg(long, value_name = "EPIC")]
        parent: Option<i64>,
        /// Plan the item's task as a standing session: it stays open until you release it (`close`, or `release` typed in its
        /// tab). Only the user's own flag.
        #[arg(long)]
        keep: bool,
        #[command(flatten)]
        loop_args: LoopArgs,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Make an item wait for others: it is blocked until each is done. Refused for itself, an item not in the backlog or
    /// blocked, a blocked item that does not return to the backlog, a cancelled dependency, and a cycle.
    Depend {
        /// The item that waits.
        id: i64,
        /// The items it waits for; repeatable.
        #[arg(long = "on", value_name = "ID", required = true)]
        on: Vec<i64>,
        /// Wait until each is merged and installed in headwork, not only merged; allowed only on items of the headwork project.
        #[arg(long)]
        installed: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Remove a dependency; the item's block is settled again: with nothing left to wait for it goes back to what it was,
    /// else it is blocked for the dependency that still waits (`dep_cancelled` while one is cancelled).
    Undepend {
        /// The item that waited.
        id: i64,
        /// The item it no longer waits for.
        #[arg(long = "on", value_name = "ID")]
        on: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Relate two items with a note line on each: `--see-also` (both name each other) or `--duplicate-of` (the first repeats the
    /// second). Nothing else changes; a note already there is not added twice.
    Relate {
        /// The item that gets the first note.
        id: i64,
        /// The other item.
        #[arg(
            long,
            value_name = "ID",
            conflicts_with = "duplicate_of",
            required_unless_present = "duplicate_of"
        )]
        see_also: Option<i64>,
        /// The item this one repeats.
        #[arg(long, value_name = "ID")]
        duplicate_of: Option<i64>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Mark an item no live task works on done, today.
    Done {
        /// The item's id.
        id: i64,
        /// What was done.
        #[arg(long)]
        note: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Start an analyzed item: backlog to in progress. Refused for an item never analyzed (`backlog analyze` first, or
    /// `spawn --backlog`), except a `For you` item, which only moves. An analyzed plain item spawns its task from its
    /// stored plan; an analyzed epic moves and the epic runner starts its ready children. With `--now` the item needs no
    /// analysis: its task spawns from the flags stored on it and the flag table, for a kind `[dispatch] start_now_kinds`
    /// lists.
    Start {
        /// The item's id.
        id: i64,
        /// Start an item never analyzed at once.
        #[arg(long)]
        now: bool,
        /// Start the item's task as a standing session: it stays open until you release it (`close`, or `release` typed in
        /// its tab). Refused with a planned `close` of `silent`.
        #[arg(long)]
        keep: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Analyze items, each on its own: an `explore` analyzer linked to the item writes its analysis to
    /// `<home>/ideas/<id>-<slug>.md`, a file that is never committed; when it ends, the item is blocked `decision` for your
    /// review (`backlog unblock` starts it, `backlog analyze` again re-analyzes, `backlog later` parks it).
    Analyze {
        /// The items' ids.
        #[arg(required = true)]
        ids: Vec<i64>,
        /// Your words for a re-analysis, added to each item as a note line and quoted in the brief.
        #[arg(long)]
        note: Option<String>,
        /// Park each item in the backlog, analyzed, when its analysis finishes instead of starting it.
        #[arg(long)]
        park: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Start the dependencies of an item that waits, each on its own: what its state allows (analyze an idea, start an
    /// analyzed item, approve an analysis, retry a lost task, start the epic of a child). Without `--only` it runs the ready
    /// frontier minus the paused and the held.
    StartDeps {
        /// The item that waits.
        id: i64,
        /// Start only these dependencies, which must stand on the item's frontier; a paused one is resumed.
        #[arg(long, value_delimiter = ',')]
        only: Option<Vec<i64>>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Park an item blocked for a decision (an analysis under review) back in the backlog; while its analyzer still works,
    /// park it when the analysis finishes instead of starting it.
    Later {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Cancel an item that is not wanted any more; kept in the store and not exported. Refused while a live task works
    /// on it: drop the task first.
    Cancel {
        /// The item's id.
        id: i64,
        /// Why it is cancelled; optional, recorded with the cancel.
        #[arg(long)]
        reason: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Block an item until something happens.
    Block {
        /// The item's id.
        id: i64,
        /// `decision` (it needs the user's call), `event` (it waits for something outside) or `paused` (put off on purpose,
        /// for later: any open item no live task works on, an epic with its open children; its dependants wait as
        /// `dep_paused`; only `backlog unblock` resumes it).
        #[arg(long)]
        reason: headwork_core::backlog::BlockReason,
        /// The decision, the event, or why it is paused.
        #[arg(long)]
        note: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Take a blocked item back to the status it had before its block. On a block an improvement loop put there it is your answer
    /// too: a stopped loop goes on, and a pull request the git host cannot resolve counts as closed.
    Unblock {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Respawn an item whose task was lost or ended partial, or that is in progress with no live task.
    Retry {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Take a done or cancelled item back to the backlog.
    Reopen {
        /// The item's id.
        id: i64,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Change an item.
    Edit {
        /// The item's id.
        id: i64,
        /// The new text.
        #[arg(long)]
        text: Option<String>,
        /// The new title, at most 70 characters.
        #[arg(long)]
        title: Option<String>,
        /// The new project.
        #[arg(long)]
        project: Option<String>,
        /// The new subheading; `none` takes the item out of its subheading.
        #[arg(long)]
        section: Option<String>,
        /// The new owner: `user` or `agent`.
        #[arg(long, value_parser = one_of::<headwork_core::backlog::BacklogOwner>())]
        owner: Option<headwork_core::backlog::BacklogOwner>,
        /// The new first day, `YYYY-MM-DD`, or `none` to clear it.
        #[arg(long, value_name = "DATE|none")]
        not_before: Option<String>,
        /// The new due day, `YYYY-MM-DD`, or `none` to clear it.
        #[arg(long, value_name = "DATE|none")]
        due: Option<String>,
        /// Add a sub-bullet.
        #[arg(long, value_name = "NOTE")]
        append: Option<String>,
        /// Say go (`on`: the item runner starts it once it is ready, at any hour) or take the go back (`off`); the user's
        /// alone.
        #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
        go: Option<String>,
        /// Make the item a child of epic <ID>.
        #[arg(long, value_name = "ID", conflicts_with = "no_parent")]
        parent: Option<i64>,
        /// Take the item out of its epic.
        #[arg(long)]
        no_parent: bool,
        /// The planned model; the flag table's when never set.
        #[arg(long, value_parser = one_of::<Model>())]
        model: Option<Model>,
        /// The planned review level, 0 to 3; the flag table's when never set (1 for code kinds).
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=3))]
        review: Option<u8>,
        /// The planned merge mode; the flag table's when never set.
        #[arg(long, value_parser = one_of::<MergeMode>())]
        merge: Option<MergeMode>,
        /// The planned close mode; the flag table's when never set.
        #[arg(long, value_parser = one_of::<CloseMode>())]
        close: Option<CloseMode>,
        /// The planned effort; the flag table's when never set.
        #[arg(long, value_parser = one_of::<Effort>())]
        effort: Option<Effort>,
        /// Whether the task adds a store migration (`on`), so a second such task of the project waits; `off` clears it.
        #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
        migration: Option<String>,
        /// The me-sim scene the task works on, so a second task on the same scene waits; an empty value clears it.
        #[arg(long, value_name = "ID", value_parser = parse_scene_arg)]
        scene: Option<String>,
        /// Whether the item's task starts as a standing session (`on`); `off` clears it. Only the user's own flag.
        #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
        keep: Option<String>,
        #[command(flatten)]
        loop_args: LoopArgs,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `migrate` does.
#[derive(Debug, Subcommand)]
enum MigrateAction {
    /// The notes of every configured repository: pending, applied, skipped, not applicable.
    List {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Read the refs fetched before; touch no network.
        #[arg(long)]
        no_fetch: bool,
    },
    /// One note in full.
    Show {
        /// `<repo>/<id>`, or the id when only one repository has it.
        note: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run a note: its check, then its steps in order. Stops at the first confirm step (exit 3) or user step (exit 4)
    /// and prints what to ask; exit 1 when a step fails.
    Apply {
        /// `<repo>/<id>`, or the id when only one repository has it.
        note: String,
        /// Go on from this step (0 is the pull before the steps), skipping the check.
        #[arg(long)]
        from: Option<usize>,
        /// The user agreed to the step `--from` names, or did it.
        #[arg(long, requires = "from")]
        confirmed: bool,
        /// The machine's name for steps that use it, when `[machine] name` is not set in config.toml.
        #[arg(long)]
        machine: Option<String>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Record a note as applied or skipped without running it.
    Mark {
        /// `<repo>/<id>`, or the id when only one repository has it.
        note: String,
        /// How to record it.
        #[arg(value_enum)]
        state: SettledArg,
        /// Why.
        #[arg(long)]
        reason: String,
    },
    /// Validate the notes in `<path>/migrations/` (the working tree), for gates. Exits 1 on a problem.
    Check {
        /// The repository folder; the current folder when absent.
        path: Option<PathBuf>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `project` does.
#[derive(Debug, Subcommand)]
enum ProjectAction {
    /// Register the git repository holding PATH (default: the current folder) as `[project.<name>]` with its `main`; every
    /// other key is detected. Creates `config.toml` when it is missing.
    Add {
        /// A folder inside the repository.
        path: Option<PathBuf>,
        /// The project name: else the repository name of `origin`, else the folder name.
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove a project's table from `config.toml`. Refused while a live task of the project runs.
    Remove {
        /// The project name.
        name: String,
    },
    /// List the projects: name, main checkout and the keys detected from the repository.
    List {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `config` does.
#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Parse `config.toml` with detection. Exits 1 on a problem.
    Check {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Print the config, or each key with where it came from: `file`, `detected` or `default`.
    Show {
        /// One line per key: key, layer, value.
        #[arg(long)]
        origin: bool,
        /// Every key the config accepts with its default; keys this machine sets are marked `set`.
        #[arg(long, conflicts_with = "origin")]
        defaults: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Print `docs/reference.md`: every config key with its default and allowed values, every command and flag.
    Reference,
}

/// What `comment` does.
#[derive(Debug, Subcommand)]
enum CommentAction {
    /// List the comments of one task, or of every task, with their state.
    List {
        /// The task, as `<project>-<slug>`; every task when absent.
        task: Option<String>,
        /// Also the comments that do not count (headwork's own, bots, strangers).
        #[arg(long)]
        all: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Dismiss counting, unanswered comments: they stop holding their task's worker. The user's alone.
    Dismiss {
        /// The comment rows, as `comment list` and `pr_reply` show them.
        #[arg(required = true)]
        ids: Vec<i64>,
        /// Why they are dismissed.
        #[arg(long)]
        note: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// What `rule` does.
#[derive(Debug, Subcommand)]
enum RuleAction {
    /// Decide a Bash command as a worker, with a task's scope when `--task` names one; exits 1 on a deny.
    Test {
        /// The command line, or the file with `--edit`.
        command: String,
        /// Decide an `Edit` of the file the argument names instead of a Bash command.
        #[arg(long)]
        edit: bool,
        /// Decide as this task's worker session.
        #[arg(long)]
        task: Option<String>,
        /// The working folder; the task's folder or the current one when absent.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// The checked-out branch, instead of asking git.
        #[arg(long)]
        branch: Option<String>,
        /// As if run with `run_in_background`.
        #[arg(long)]
        background: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// The flags that restart or close a desk or a console in place.
#[derive(Debug, clap::Args)]
struct ControlArgs {
    /// Restart a live one in place: end its Claude, then start it again in a tab with the same title and its
    /// conversation continued. With no name: the one this runs in, else the newest. Runs detached.
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "NAME", conflicts_with = "close")]
    restart: Option<String>,
    /// Close a live one and start nothing. With no name: the one this runs in, else the newest. Runs detached.
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "NAME")]
    close: Option<String>,
    /// With `--restart`: start a new conversation in the same tab instead of continuing the old one.
    #[arg(long, requires = "restart")]
    fresh: bool,
    /// With `--restart` or `--close`: run here and now instead of detached.
    #[arg(long, hide = true)]
    now: bool,
    /// Continue this ended session's conversation (set on the pane a restart opens).
    #[arg(long = "continue-session", hide = true, requires = "here")]
    continue_session: Option<String>,
}

/// What `headwork control` does.
#[derive(Debug, Subcommand)]
enum ControlAction {
    /// Print only the status block: the live desks and consoles, the asks waiting, In progress and the queue, the digest.
    List {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
    },
    /// Focus the live desk or console with this tab title.
    Focus {
        /// The tab title, as `control list` shows it.
        title: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
    },
    /// Restart the whole `headwork-control` session: every desk and console comes back with its title and
    /// conversation, and ones in the old `headwork-desk` and `headwork-console` sessions move into it. With
    /// `zellij_sessions = "one"` the session `headwork-all` is not restarted. Task sessions are left alone. Runs detached.
    Restart {
        /// Run here and now instead of detached.
        #[arg(long, hide = true)]
        now: bool,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// The headwork home; panes do not inherit the caller's environment.
        #[arg(long, hide = true)]
        home: Option<PathBuf>,
    },
}

/// The arguments of `wait`.
#[derive(Debug, clap::Args)]
#[command(group(
    clap::ArgGroup::new("target")
        .required(true)
        .multiple(false)
        .args(["pr", "checks", "review", "job", "task"])
))]
struct WaitArgs {
    /// Wait for this pull request (with `--merged`): a number in the repository of the current directory, or a full URL.
    #[arg(long, value_name = "N|URL", value_parser = headwork_core::wait::PrRef::parse)]
    pr: Option<headwork_core::wait::PrRef>,
    /// Wait until every check of this pull request completed: a number in the repository of the current directory, or
    /// a full URL.
    #[arg(long, value_name = "N|URL", value_parser = headwork_core::wait::PrRef::parse)]
    checks: Option<headwork_core::wait::PrRef>,
    /// Wait until this review (by id) is no longer requested, running or rechecking.
    #[arg(long, value_name = "ID")]
    review: Option<i64>,
    /// Wait until this job (by id) is over.
    #[arg(long, value_name = "ID")]
    job: Option<i64>,
    /// Wait for this task, as `<project>-<slug>` or `<project>/<slug>` (with `--merged`).
    #[arg(long, value_name = "NAME")]
    task: Option<String>,
    /// The pull request or task is merged: required with `--pr` and `--task`.
    #[arg(long)]
    merged: bool,
    /// Only with `--checks`: once every check passed, merge with a merge commit under the task's merge rules.
    #[arg(long)]
    merge: bool,
    /// Give up after this long: `90s`, `30m`, `6h` or `1d`.
    #[arg(long, default_value = "6h", value_parser = headwork_core::wait::parse_timeout)]
    timeout: std::time::Duration,
    /// Look every this many milliseconds instead of backing off; for tests.
    #[arg(long, hide = true)]
    poll_ms: Option<u64>,
}

impl WaitArgs {
    fn target(&self) -> std::result::Result<WaitTarget, &'static str> {
        if self.merge && self.checks.is_none() {
            return Err("--merge goes only with --checks");
        }
        match (&self.pr, &self.checks, self.review, self.job, &self.task) {
            (Some(pr), None, None, None, None) if self.merged => {
                Ok(WaitTarget::PrMerged(pr.clone()))
            }
            (Some(_), None, None, None, None) => Err("--pr needs --merged"),
            (None, None, None, None, Some(name)) if self.merged => {
                Ok(WaitTarget::TaskMerged(name.clone()))
            }
            (None, None, None, None, Some(_)) => Err("--task needs --merged"),
            (None, Some(pr), None, None, None) if !self.merged => {
                Ok(WaitTarget::Checks(pr.clone()))
            }
            (None, None, Some(id), None, None) if !self.merged => Ok(WaitTarget::Review(id)),
            (None, None, None, Some(id), None) if !self.merged => Ok(WaitTarget::Job(id)),
            _ => Err("--merged goes only with --pr and --task"),
        }
    }
}

/// The arguments of `spawn`.
#[derive(Debug, clap::Args)]
struct SpawnArgs {
    /// The project.
    project: String,
    /// The task's slug, kebab-case.
    slug: String,
    /// The brief file; it is copied into the home folder.
    brief: PathBuf,
    /// Removed: a kind that is main-only for the project runs in its main checkout; pass that `--kind`.
    #[arg(long = "main", hide = true, num_args = 0..=1, default_missing_value = "")]
    removed_main: Option<String>,
    /// Removed: a task closes when it is done; `--ask-close` asks the user first.
    #[arg(long = "keep", hide = true, num_args = 0..=1, default_missing_value = "")]
    removed_keep: Option<String>,
    /// The model; the machine default when absent.
    #[arg(long, value_parser = one_of::<Model>())]
    model: Option<Model>,
    /// The effort; the machine default when absent.
    #[arg(long, value_parser = one_of::<Effort>())]
    effort: Option<Effort>,
    /// Removed: workers always run in auto mode.
    #[arg(long = "mode", hide = true)]
    removed_mode: Option<String>,
    /// The task kind, `task` when absent; a kind that is main-only for the project runs in its main checkout, and kind
    /// `silent` closes silently.
    #[arg(long)]
    kind: Option<String>,
    /// Ask the user before closing, even when the task is clean; otherwise it closes when clean.
    #[arg(long)]
    ask_close: bool,
    /// Removed: use `--ask-close` to be asked before closing.
    #[arg(long = "close", hide = true)]
    removed_close: Option<String>,
    /// The review planned for the task, started at its first pull request or `done`: 0 none, 1 light, 2 standard, 3 strict.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(0..=3))]
    review: Option<u8>,
    /// Whether the worker merges its own pull request once the review passed and the gate is green: `ask` or
    /// `auto` (refused only in a project with `merge = "human"`);
    /// absent, the flag table's: `auto` at every review level, `ask` in a `merge = "human"` project.
    #[arg(long, value_parser = one_of::<MergeMode>())]
    merge: Option<MergeMode>,
    /// Removed: nobody records who chose the flags.
    #[arg(long = "decided-by", hide = true)]
    removed_decided_by: Option<String>,
    /// Removed: nobody records why the flags were chosen.
    #[arg(long = "reason", hide = true)]
    removed_reason: Option<String>,
    /// Start only after this task is merged.
    #[arg(long)]
    after: Option<String>,
    /// The task adds a store migration: it does not start while another live task of the project plans one.
    #[arg(long)]
    migration: bool,
    /// The me-sim scene the task works on: it does not start while another live task of the project works on it.
    #[arg(long, value_name = "ID", value_parser = parse_scene_arg)]
    scene: Option<String>,
    /// The backlog item (its id from `headwork backlog`) this task comes from: it moves to in progress, linked to the task,
    /// and is done when the task merges or closes. Taken from the backlog, from in progress with no live task, or blocked as
    /// `task_lost` or `partial` (a respawn). The link also brings the item's planned migration and scene.
    #[arg(long, value_name = "ID")]
    backlog: Option<i64>,
    /// Print JSON instead of text.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    if let Some(code) = headwork::ops::gh_shim::intercept() {
        return code;
    }
    headwork_adapters::std_handles::keep_from_children();
    if let Some(code) = forward_if_launcher() {
        return code;
    }
    let matches = Cli::command()
        .version(headwork::version::text())
        .get_matches_from(std::env::args_os());
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let mut out = io::stdout().lock();
    match run(cli, &mut out) {
        Ok(code) => code,
        Err(error) => {
            let mut err = io::stderr().lock();
            if writeln!(err, "headwork: {error:#}").is_err() {
                return ExitCode::from(2);
            }
            ExitCode::FAILURE
        }
    }
}

fn wait_command(args: &WaitArgs, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::wait::{self, EXIT_CANNOT_TELL, Options, Registration};
    let mut err = io::stderr().lock();
    let target = match args.target() {
        Ok(target) => target,
        Err(reason) => {
            writeln!(err, "headwork wait: {reason}")?;
            return Ok(ExitCode::from(EXIT_CANNOT_TELL));
        }
    };
    let opened = Home::locate().and_then(|home| Ok((home.open_store()?, git_host(&home))));
    let (mut store, git) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            writeln!(err, "headwork wait: cannot tell: {error:#}")?;
            return Ok(ExitCode::from(EXIT_CANNOT_TELL));
        }
    };
    let merge = args.merge.then(|| {
        wait::Caller::from_env(&store, |project| {
            let config = Home::locate()?.load_config()?;
            wait::settings_of(&config, project)
        })
    });
    let options = Options {
        poll: args.poll_ms.map(std::time::Duration::from_millis),
        merge,
        ..Options::new(target, args.timeout)
    };
    let registration = Registration::from_env(&store, &mut err)?;
    let outcome = std::env::current_dir()
        .context("reading the current directory")
        .and_then(|dir| {
            wait::run(
                &mut store,
                git.as_ref(),
                &dir,
                &options,
                registration.as_ref(),
                out,
                &mut err,
            )
        });
    match outcome {
        Ok(code) => Ok(ExitCode::from(code)),
        Err(error) => {
            writeln!(err, "headwork wait: cannot tell: {error:#}")?;
            Ok(ExitCode::from(EXIT_CANNOT_TELL))
        }
    }
}

fn sidebar_install_command(out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    let installed = headwork::ops::sidebar::install(home.root(), &Curl::default())?;
    let plugin = if installed.downloaded {
        "downloaded"
    } else {
        "already there"
    };
    writeln!(out, "plugin {plugin}: {}", installed.plugin.display())?;
    writeln!(out, "layout: {}", installed.layout.display())?;
    writeln!(
        out,
        "set `zellij_sidebar = true` under `[machine]`, restart the Zellij sessions, then grant the plugin its \
         permissions once: in the sidebar press Alt+h, then y"
    )?;
    Ok(ExitCode::SUCCESS)
}

fn gate_command(action: GateAction, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::gate;
    let home = Home::locate()?;
    match action {
        GateAction::Run {
            class,
            force,
            command,
        } => {
            let code = gate::run(&home, class, force, &command, &mut io::stderr())?;
            Ok(ExitCode::from(code))
        }
        GateAction::Status { json } => {
            let status = gate::status(&home);
            if json {
                json_out(out, &status)?;
            } else {
                gate::write_status(&status, out)?;
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Runs as the windowless launcher when this program is `headworkw` ([`headwork::ops::windowless`]).
fn forward_if_launcher() -> Option<ExitCode> {
    use headwork::ops::windowless;
    let exe = std::env::current_exe().ok()?;
    if !windowless::is_launcher(&exe) {
        return None;
    }
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let forwarded = Home::locate().and_then(|home| windowless::forward(&exe, &args, &home));
    Some(forwarded.unwrap_or(ExitCode::FAILURE))
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per command that needs no store"
)]
fn run(cli: Cli, out: &mut impl Write) -> Result<ExitCode> {
    let despite_pause = cli.despite_pause;
    if !matches!(cli.command, Command::Dev { .. } | Command::Eval { .. })
        && let Err(error) = sandboxed::refuse_over_sandbox(&cli.command)
    {
        if let Command::Hook { event, .. } = cli.command {
            return Ok(failed_hook(event, &Unanswered::Error(error)));
        }
        return Err(error);
    }
    let command = match cli.command {
        Command::Dev { action } => return dev_command(action, out),
        Command::Eval { action } => return eval_command(action, out),
        Command::Hook { event, split } => return Ok(hook_command(event, split, out)),
        Command::McpMissing => return mcp_missing_command(out),
        Command::Mcp { serve: true } => return mcp_command(),
        Command::Mcp { serve: false } => return relay_command(),
        Command::Exited {
            session,
            task,
            code,
            launcher_pid,
            home,
        } => {
            exited(
                &Home::at(home)?,
                &session,
                task.map(TaskId),
                code,
                launcher_pid,
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Install { dir, json } => return install_command(&dir, json, out),
        Command::Update {
            dry_run,
            wait,
            to,
            restore_store,
            dir,
            after,
            json,
        } => {
            let opts = UpdateOptions {
                dry_run,
                wait_min: wait,
                to,
                restore_store: restore_store.map(|copy| {
                    if copy.as_os_str().is_empty() {
                        RestoreStore::Newest
                    } else {
                        RestoreStore::Copy(copy)
                    }
                }),
            };
            return update_command(&dir, &opts, after.as_deref(), json, out);
        }
        Command::Release {
            no_update,
            dry_run,
            by,
            task,
            json,
        } => {
            let opts = release_options(dry_run, no_update);
            return release_command(opts, by, task.map(TaskId), json, out);
        }
        Command::Tick {
            install,
            uninstall,
            json,
            ..
        } if install || uninstall => return schedule_command(install, json, out),
        Command::Tick { nudge: true, .. } => {
            let home = Home::locate()?;
            tick_wake::nudge(home.root());
            writeln!(out, "tick nudged")?;
            return Ok(ExitCode::SUCCESS);
        }
        Command::Tick {
            looping: true,
            runs,
            every_s,
            ..
        } => return tick_loop_command(LoopOptions { runs, every_s }, out),
        Command::Rule {
            action:
                RuleAction::Test {
                    command,
                    edit,
                    task,
                    cwd,
                    branch,
                    background,
                    json,
                },
        } => {
            let probe = RuleProbe {
                command: &command,
                edit,
                task: task.as_deref(),
                cwd,
                branch,
                background,
            };
            return rule_test(&probe, json, out);
        }
        Command::Doctor { claude_dir, json } => return doctor_command(claude_dir, json, out),
        Command::Console {
            model,
            effort,
            here,
            resume,
            new,
            project,
            json,
            control,
            home,
            workspace,
            name,
        } => {
            let home = Home::at(home)?;
            if let Some(code) = control_session_command(&home, Role::Console, &control, json, out)?
            {
                return Ok(code);
            }
            let defaults = home
                .load_config()
                .map_or_else(|_| ConsoleConfig::default(), |config| config.console);
            let start = ConsoleStart {
                model: model.unwrap_or(defaults.model),
                effort: effort.unwrap_or(defaults.effort),
                resume: resume || control.continue_session.is_some(),
                new,
                project,
                continue_session: control.continue_session,
                ..ConsoleStart::default()
            };
            return console_command(
                &home,
                &start,
                here,
                json,
                (workspace.as_deref(), name.as_deref()),
                out,
            );
        }
        Command::Desk {
            model,
            effort,
            here,
            resume,
            new: _,
            focus,
            project,
            json,
            control,
            home,
            workspace,
            name,
        } => {
            let home = Home::at(home)?;
            if let Some(code) = control_session_command(&home, Role::Desk, &control, json, out)? {
                return Ok(code);
            }
            let defaults = home
                .load_config()
                .map_or_else(|_| DeskConfig::default(), |config| config.desk);
            let start = ConsoleStart {
                model: model.unwrap_or(defaults.model),
                effort: effort.unwrap_or(defaults.effort),
                resume: resume || control.continue_session.is_some(),
                new: !focus,
                project,
                role: Role::Desk,
                continue_session: control.continue_session,
                title: None,
            };
            return console_command(
                &home,
                &start,
                here,
                json,
                (workspace.as_deref(), name.as_deref()),
                out,
            );
        }
        Command::Control {
            action: Some(ControlAction::Restart { now, json, home }),
            ..
        } => return control_restart_command(&Home::at(home)?, now, json, out),
        Command::Control {
            action: Some(ControlAction::List { json, home }),
            ..
        } => return control_list_command(&Home::at(home)?, json, out),
        Command::Control {
            action: Some(ControlAction::Focus { title, json, home }),
            ..
        } => return control_focus_command(&Home::at(home)?, &title, json, out),
        Command::Control {
            new,
            no_attach,
            json,
            home,
            action: None,
        } => return control_command(&Home::at(home)?, new, no_attach, json, out),
        Command::Start { json, home } => {
            return control_command(&Home::at(home)?, true, true, json, out);
        }
        Command::Restore { copy, json } => return restore_command(copy, json, out),
        Command::Gate { action } => return gate_command(action, out),
        Command::Job {
            action:
                JobAction::Hold {
                    files,
                    gate,
                    command,
                },
        } => {
            let home = gate.map(|_| Home::locate()).transpose()?;
            let code = headwork::ops::job_hold::hold(home, &files, gate, command)?;
            return Ok(ExitCode::from(code));
        }
        Command::Sidebar {
            action: SidebarAction::Install,
        } => return sidebar_install_command(out),
        Command::Wait(args) => return wait_command(&args, out),
        Command::Flow {
            action: FlowAction::Check { name, json },
        } => return flow_check_command(name.as_deref(), json, out),
        Command::Migrate { action } => return migrate_command(action, out),
        Command::ReleaseNotes {
            from_tag,
            to,
            no_store,
        } => {
            return release_notes_command(&from_tag, &to, no_store, out);
        }
        Command::Config { action } => return config_command(&action, out),
        Command::Project { action } => return project_command(action, out),
        Command::Launch {
            task,
            session,
            fresh,
            crash,
            home,
        } => {
            return launch_command(&Home::at(home)?, task, &session, (fresh, crash));
        }
        Command::Park {
            deadline,
            home,
            json,
        } => return park_command(&Home::at(home)?, deadline, json, out),
        Command::Restart {
            deadline,
            wait,
            here,
            home,
            json,
        } => return restart_command(&Home::at(home)?, (deadline, wait), here, json, out),
        Command::Resume {
            logon,
            wait,
            home,
            json,
        } => {
            return resume_command(&Home::at(home)?, (logon, wait), (json, despite_pause), out);
        }
        Command::Finish {
            task,
            wait_pid,
            home,
        } => return finish_command(&Home::at(home)?, TaskId(task), wait_pid),
        Command::SelfExit {
            task,
            session,
            after,
            home,
        } => return self_exit_command(&Home::at(home)?, TaskId(task), &session, after, out),
        other @ (Command::Board { .. }
        | Command::Status { .. }
        | Command::Log { .. }
        | Command::Spawn(_)
        | Command::Backlog(_)
        | Command::Queue { .. }
        | Command::Dispatch { .. }
        | Command::Close { .. }
        | Command::Answer { .. }
        | Command::Comment { .. }
        | Command::Tick { .. }
        | Command::Jobs { .. }
        | Command::Job { .. }
        | Command::Retitle { .. }
        | Command::Read { .. }
        | Command::Unread { .. }
        | Command::Recap { .. }
        | Command::Report { .. }
        | Command::Review { .. }
        | Command::Digest { .. }
        | Command::Snapshot { .. }
        | Command::ShadowReport { .. }
        | Command::Usage { .. }
        | Command::Numbers { .. }
        | Command::Clean { .. }
        | Command::Reap { .. }
        | Command::Limit { .. }) => other,
    };
    let home = Home::locate()?;
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store
        .sync_projects(&config)
        .context("recording the configured projects")?;
    if despite_pause {
        store.allow_despite_pause();
    }
    if starts_work(&command) {
        headwork::ops::dispatch::refuse_while_paused(&store)?;
    }
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let ctx = Ctx {
        home: &home,
        config: &config,
        exe: &exe,
    };
    match command {
        Command::Board { all, json, items } => board(&mut store, &ctx, all, json, items, out),
        Command::Status { all, json } => status_command(&mut store, &ctx, all, json, out),
        Command::Limit { json, action } => limit_command(&mut store, json, action, out),
        Command::Log { name, limit, json } => log(&store, &ctx, name, limit, json, out),
        Command::Spawn(args) => spawn_command(&mut store, &ctx, args, out),
        Command::Backlog(args) => backlog_command(&mut store, &ctx, args, out),
        Command::Dispatch { action, json } => dispatch_command(&mut store, &ctx, action, json, out),
        Command::Queue { order, json } => queue_command(&mut store, &ctx, &order, json, out),
        Command::Close { name, force, json } => {
            close_command(&mut store, &ctx, &name, force, json, out)
        }
        Command::Answer { ask, choice, json } => {
            answer_command(&mut store, &ctx, AskId(ask), &choice, json, out)
        }
        Command::Comment { action } => comment_command(&mut store, &ctx, action, out),
        Command::Tick { json, .. } => tick_command(
            &mut store,
            &ctx,
            TickMode {
                json,
                pass: Pass::Full,
                stamped: false,
            },
            &mut TickCache::default(),
            out,
        ),
        Command::Jobs { json } => jobs_command(&store, &ctx, json, out),
        Command::Job {
            action: JobAction::Start { id },
        } => {
            let job = ctx.with_env(|env| headwork::ops::jobs::start_parked(&mut store, env, id))?;
            let pid = job
                .pid
                .map_or_else(|| "-".to_owned(), |pid| pid.to_string());
            writeln!(
                out,
                "job {} (`{}`) runs as process {pid}",
                job.id, job.label
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Job {
            action: JobAction::Forget { id, reason },
        } => {
            let job = headwork::ops::jobs::forget(&mut store, id, &reason, Actor::User)?;
            writeln!(out, "job {} (`{}`) is over: {reason}", job.id, job.label)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Review {
            action: ReviewAction::Yield { since, json },
        } => {
            headwork::ops::review_yield::show(&store, since.as_deref(), json, out)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Review {
            action: ReviewAction::Show { review, json },
        } => {
            headwork::ops::review_show::show(&store, review, json, out)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Review {
            action:
                ReviewAction::Drop {
                    findings,
                    note,
                    json,
                },
        } => drop_command(&mut store, &ctx, &findings, &note, json, out),
        Command::Review {
            action: ReviewAction::End { review, note, json },
        } => end_command(&mut store, &ctx, review, &note, json, out),
        Command::Recap {
            write: Some(text), ..
        } => {
            let body = if text == "-" {
                let mut buffer = String::new();
                io::Read::read_to_string(&mut io::stdin().lock(), &mut buffer)
                    .context("reading the recap from standard input")?;
                buffer
            } else {
                text
            };
            tool_command(
                &mut store,
                &ctx,
                "recap",
                &serde_json::json!({ "text": body }),
                out,
            )
        }
        Command::Recap {
            name: Some(name), ..
        } => recap_command(&store, ctx.config, &name, out),
        Command::Recap { name: None, .. } => bail!("name a task, or pass --write"),
        Command::Report {
            status,
            summary,
            links,
            pr,
        } => {
            let mut args =
                serde_json::json!({ "status": status, "summary": summary, "links": links });
            if let Some(pr) = pr {
                args["pr"] = serde_json::json!(pr);
            }
            tool_command(&mut store, &ctx, "report", &args, out)
        }
        Command::Digest { json } => digest_command(&store, &ctx, json, out),
        Command::Snapshot {
            out: target,
            stdout,
            all,
            json,
        } => snapshot_command(&store, &ctx, target.as_deref(), stdout, all, json, out),
        Command::Read { id, .. } => {
            let actor = Identity::resolve(ctx.home, &store)?.actor();
            let target = id.map_or(
                headwork::ops::unread::ReadTarget::All,
                headwork::ops::unread::ReadTarget::Item,
            );
            let marked = headwork::ops::unread::read(&mut store, actor, target)?;
            if marked.is_empty() {
                writeln!(out, "no unread results")?;
            }
            for item in marked {
                writeln!(out, "#{item} marked read")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Unread { id } => {
            let actor = Identity::resolve(ctx.home, &store)?.actor();
            headwork::ops::unread::unread(&mut store, actor, id)?;
            writeln!(out, "#{id} marked unread")?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Retitle { name } => retitle_command(&store, &ctx, name.as_deref(), out),
        Command::ShadowReport { since, json } => {
            shadow_command(&store, &ctx, since.as_deref(), json, out)
        }
        Command::Usage {
            by,
            since,
            task,
            unmanaged,
            backfill,
            no_read,
            gaps,
            stalls,
            json,
        } => {
            if stalls {
                let report = usage::stalls(&store, since.as_deref())?;
                if json {
                    json_out(out, &report)?;
                } else {
                    out.write_all(render::usage_stalls(&report).as_bytes())?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            let options = UsageOptions {
                by: by.parse()?,
                since,
                task,
                unmanaged,
            };
            let read = (!no_read && !ctx.home.is_sandbox()).then_some(backfill);
            usage_command(&mut store, &ctx, &options, read, gaps, json, out)
        }
        Command::Numbers {
            since,
            no_read,
            record,
            json,
        } => numbers_command(
            &mut store,
            &ctx,
            (since.as_deref(), !no_read && !ctx.home.is_sandbox()),
            record,
            json,
            out,
        ),
        Command::Clean { dry_run, gc, json } => {
            clean_command(&mut store, &ctx, CleanOptions { dry_run, gc }, json, out)
        }
        Command::Reap {
            dry_run,
            just_ended,
            json,
        } => {
            let options = ReapOptions {
                dry_run,
                just_ended,
            };
            reap_command(&mut store, &ctx, options, json, out)
        }
        Command::Launch { .. }
        | Command::Park { .. }
        | Command::Restart { .. }
        | Command::Resume { .. }
        | Command::Finish { .. }
        | Command::SelfExit { .. }
        | Command::Doctor { .. }
        | Command::Console { .. }
        | Command::Desk { .. }
        | Command::Control { .. }
        | Command::Start { .. }
        | Command::Restore { .. }
        | Command::Gate { .. }
        | Command::Sidebar { .. }
        | Command::Wait(_)
        | Command::Flow { .. }
        | Command::Config { .. }
        | Command::Project { .. }
        | Command::Migrate { .. }
        | Command::ReleaseNotes { .. }
        | Command::Hook { .. }
        | Command::Mcp { .. }
        | Command::McpMissing
        | Command::Exited { .. }
        | Command::Install { .. }
        | Command::Update { .. }
        | Command::Release { .. }
        | Command::Rule { .. }
        | Command::Job { .. }
        | Command::Dev { .. }
        | Command::Eval { .. } => Ok(ExitCode::SUCCESS),
    }
}

fn dev_command(action: DevAction, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::dev::{InitOptions, checkout_root, init};
    let DevAction::Init {
        name,
        empty,
        force,
        json,
    } = action;
    let here = std::env::current_dir().context("reading the current directory")?;
    let made = init(
        &checkout_root(&here)?,
        InitOptions {
            name: &name,
            empty,
            force,
        },
    )?;
    if json {
        json_out(out, &made)?;
    } else {
        out.write_all(made.text().as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn eval_command(action: EvalAction, out: &mut impl Write) -> Result<ExitCode> {
    let (name, force, json) = match action {
        EvalAction::Run(args) => return eval_run_command(args, out),
        EvalAction::Baseline(args) => return eval_baseline_command(args, out),
        EvalAction::Support => {
            writeln!(out, "{}", headwork::ops::eval::SUPPORT)?;
            return Ok(ExitCode::SUCCESS);
        }
        EvalAction::AnswerDialog => return answer_dialog_command(out),
        EvalAction::Init { name, force, json } => (name, force, json),
    };
    let here = std::env::current_dir().context("reading the current directory")?;
    let made = headwork::ops::eval::init(
        &headwork::ops::dev::checkout_root(&here)?,
        &name,
        force,
        &std::env::current_exe().context("finding the headwork program")?,
    )?;
    if json {
        json_out(out, &made)?;
    } else {
        out.write_all(made.text().as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn answer_dialog_command(out: &mut impl Write) -> Result<ExitCode> {
    let session = std::env::var(headwork_adapters::runtime::ENV_SESSION)
        .context("this hook runs inside a session headwork started")?;
    let mut text = String::new();
    io::Read::read_to_string(&mut io::stdin().lock(), &mut text)
        .context("reading the hook's input")?;
    let answered = headwork::ops::eval::answer_dialog(
        &Home::locate()?,
        &session,
        &parse_input(&text)?,
        headwork::ops::eval::Patience::default(),
    )?;
    if let Some(answered) = answered {
        writeln!(out, "{answered}")?;
    }
    Ok(ExitCode::SUCCESS)
}

fn eval_run_command(args: EvalRunArgs, out: &mut impl Write) -> Result<ExitCode> {
    let here = std::env::current_dir().context("reading the current directory")?;
    let report = headwork::ops::eval::suite(
        &headwork::ops::dev::checkout_root(&here)?,
        &headwork::ops::eval::Options {
            tier: match args.tier {
                EvalTier::Fake => headwork::ops::eval::Tier::Fake,
                EvalTier::Live => headwork::ops::eval::Tier::Live,
            },
            cases: args.cases,
            binary: args.binary,
            fake_claude: args.fake_claude,
            runs: args.runs,
            baseline: args.baseline,
            save_baseline: args.save_baseline,
            stored: Some(Home::locate()?.root().to_owned()),
        },
        &mut io::stderr().lock(),
    )?;
    if args.json {
        json_out(out, &report)?;
    } else {
        out.write_all(report.markdown().as_bytes())?;
        writeln!(
            out,
            "\nresults in {}",
            headwork::link::for_stdout(Path::new(&report.folder))
        )?;
    }
    Ok(if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn eval_baseline_command(args: EvalBaselineArgs, out: &mut impl Write) -> Result<ExitCode> {
    let here = std::env::current_dir().context("reading the current directory")?;
    let home = Home::locate()?;
    let config = home.load_config()?;
    let repo = config.update_repo().context(
        "no repository to take releases from: set `allowed_repos` of the `[update]` project",
    )?;
    let (report, stored) = headwork::ops::eval::baseline(
        &headwork::ops::dev::checkout_root(&here)?,
        &headwork::ops::eval::ReleaseRun {
            releases: &Curl::discovered(),
            repo: repo.as_str(),
            asset: headwork_adapters::release::asset_name()?,
            home: home.root(),
            tag: args.release,
            cases: args.cases,
            runs: args.runs,
            tier: headwork::ops::eval::Tier::Live,
            fake_claude: None,
        },
        &mut io::stderr().lock(),
    )?;
    if args.json {
        json_out(out, &report)?;
    } else {
        out.write_all(report.markdown().as_bytes())?;
        writeln!(
            out,
            "\nresults in {}\nbaseline stored in {}",
            headwork::link::for_stdout(Path::new(&report.folder)),
            headwork::link::for_stdout(&stored)
        )?;
    }
    Ok(if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn standalone<T>(
    home: &Home,
    actor: Actor,
    act: impl FnOnce(&mut Store, &Env<'_>) -> Result<T>,
) -> Result<T> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store
        .sync_projects(&config)
        .context("recording the configured projects")?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let host = host_for(home, &config)?;
    let env = Env {
        home,
        config: &config,
        host: host.as_ref(),
        exe: &exe,
        actor,
    };
    act(&mut store, &env)
}

fn park_command(home: &Home, deadline: u64, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    let opts = ParkOptions {
        deadline: std::time::Duration::from_secs(deadline),
        ..ParkOptions::default()
    };
    let report = standalone(home, Actor::User, |store, env| park(store, env, opts))?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::parked(&report).as_bytes())?;
    }
    Ok(if report.safe_to_restart {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn restart_command(
    home: &Home,
    (deadline, wait): (u64, u64),
    here: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let options = RestartOptions::new(
        std::time::Duration::from_secs(deadline),
        std::time::Duration::from_secs(wait),
    );
    if !here {
        let detached = standalone(home, Actor::User, |store, env| {
            if headwork::ops::restart::would_end_itself(headwork::ops::restart::in_surface()) {
                headwork::ops::restart::start_detached(store, env, &options).map(Some)
            } else {
                Ok(None)
            }
        })?;
        if let Some(pid) = detached {
            let log = home.root().join("restart.log");
            if json {
                json_out(out, &serde_json::json!({ "detached": pid, "log": log }))?;
            } else {
                writeln!(
                    out,
                    "restart closes this pane too, so it goes on detached (pid {pid}); its report is in {}",
                    headwork::link::for_stdout(&log)
                )?;
            }
            return Ok(ExitCode::SUCCESS);
        }
    }
    let report = standalone(home, Actor::User, |store, env| {
        let git = git_host(env.home);
        let tools = headwork::ops::restart::Tools {
            git: git.as_ref(),
            scheduler: &Schtasks,
            processes: &headwork::ops::restart::SystemProcesses,
        };
        headwork::ops::restart::restart(store, env, tools, &options)
    })?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::restarted(&report).as_bytes())?;
    }
    Ok(if report.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn resume_command(
    home: &Home,
    (logon, wait): (bool, u64),
    (json, despite_pause): (bool, bool),
    out: &mut impl Write,
) -> Result<ExitCode> {
    let claude_dir = home.claude_dir().to_path_buf();
    let opts = ResumeOptions {
        logon,
        wait_for_host: std::time::Duration::from_secs(wait),
        claude_dir,
    };
    let own_surface = resume::own_surface();
    if let Some(surface) = own_surface {
        let detached = standalone(home, Actor::User, |store, env| {
            if despite_pause {
                store.allow_despite_pause();
            }
            if resume::would_close(store, env, &surface)? {
                resume::start_detached(store, env, logon, opts.wait_for_host).map(Some)
            } else {
                Ok(None)
            }
        })?;
        if let Some(pid) = detached {
            if json {
                json_out(out, &serde_json::json!({ "detached": pid }))?;
            } else {
                writeln!(
                    out,
                    "resume reopens the session in this pane, so it goes on detached (pid {pid}); this pane closes and \
                     `headwork board` shows the result"
                )?;
            }
            return Ok(ExitCode::SUCCESS);
        }
    }
    let report = standalone(home, Actor::User, |store, env| {
        if despite_pause {
            store.allow_despite_pause();
        }
        resume(store, env, &opts)
    })?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::resumed(&report).as_bytes())?;
    }
    let failed = report
        .tasks
        .iter()
        .any(|task| matches!(task.outcome, TaskOutcome::Failed { .. }));
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn jobs_command(
    store: &Store,
    ctx: &Ctx<'_>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let jobs = headwork::ops::jobs::statuses(ctx.home, ctx.config, store.open_jobs(None)?);
    if json {
        json_out(out, &jobs)?;
    } else {
        out.write_all(render::jobs(&jobs).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn retitle_command(
    store: &Store,
    ctx: &Ctx<'_>,
    name: Option<&str>,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let only = name
        .map(|name| {
            store
                .find_task(name)?
                .with_context(|| format!("no task named `{name}`"))
        })
        .transpose()?;
    let (done, failed) =
        ctx.with_env(|env| headwork::ops::title::retitle(store, env, only.as_ref()))?;
    for item in &done {
        writeln!(out, "{} -> {}", item.surface, item.title)?;
    }
    for line in &failed {
        writeln!(out, "failed: {line}")?;
    }
    if done.is_empty() && failed.is_empty() {
        writeln!(out, "no live session to retitle")?;
    }
    Ok(if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn digest_command(
    store: &Store,
    ctx: &Ctx<'_>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let digest = headwork::ops::digest::digest(store, ctx.config)?;
    if json {
        json_out(out, &digest)?;
    } else if digest.is_empty() {
        writeln!(out, "nothing waits on you")?;
    } else {
        out.write_all(digest.render().as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn snapshot_command(
    store: &Store,
    ctx: &Ctx<'_>,
    target: Option<&Path>,
    stdout: bool,
    all: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let text = headwork::ops::snapshot::markdown(store, ctx.home, ctx.config, all)?;
    if stdout {
        out.write_all(text.as_bytes())?;
        return Ok(ExitCode::SUCCESS);
    }
    let path = headwork::ops::snapshot::target(ctx.home, target);
    let bytes = headwork::ops::snapshot::write(&path, &text)?;
    if json {
        json_out(
            out,
            &serde_json::json!({ "path": path.display().to_string(), "bytes": bytes }),
        )?;
    } else {
        writeln!(out, "{} ({bytes} bytes)", headwork::link::for_stdout(&path))?;
    }
    Ok(ExitCode::SUCCESS)
}

fn tool_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    tool: &str,
    args: &serde_json::Value,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let identity = Identity::resolve(ctx.home, store)?;
    let git = git_host(ctx.home);
    let host = host_for(ctx.home, ctx.config)?;
    let env = Env {
        home: ctx.home,
        config: ctx.config,
        host: host.as_ref(),
        exe: ctx.exe,
        actor: Actor::User,
    };
    let reply = Server::new(store, env, git.as_ref(), identity).run_tool(tool, args)?;
    writeln!(out, "{reply}")?;
    Ok(ExitCode::SUCCESS)
}

fn recap_command(
    store: &Store,
    config: &Config,
    name: &str,
    out: &mut impl Write,
) -> Result<ExitCode> {
    out.write_all(headwork::ops::recap::newest_text(store, config, name)?.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

/// What every command that opens panes needs, besides the store.
struct Ctx<'a> {
    home: &'a Home,
    config: &'a Config,
    exe: &'a Path,
}

impl Ctx<'_> {
    /// Moves running tasks whose session is gone to `interrupted` ([`headwork::ops::lost::reconcile`]); over a sandbox
    /// home nothing, since its sessions are made up and their pids are no business of the store.
    fn reconcile_lost(&self, store: &mut Store) -> Result<()> {
        if self.home.is_sandbox() {
            return Ok(());
        }
        self.with_env(|env| headwork::ops::lost::reconcile(store, env).map(drop))
    }

    fn with_env<T>(&self, act: impl FnOnce(&Env<'_>) -> Result<T>) -> Result<T> {
        self.with_actor(Actor::User, act)
    }

    fn with_actor<T>(&self, actor: Actor, act: impl FnOnce(&Env<'_>) -> Result<T>) -> Result<T> {
        let host = host_for(self.home, self.config)?;
        act(&Env {
            home: self.home,
            config: self.config,
            host: host.as_ref(),
            exe: self.exe,
            actor,
        })
    }
}

fn json_out(out: &mut impl Write, value: &impl serde::Serialize) -> Result<()> {
    serde_json::to_writer_pretty(&mut *out, value)?;
    writeln!(out)?;
    Ok(())
}

fn board(
    store: &mut Store,
    ctx: &Ctx<'_>,
    all: bool,
    json: bool,
    items: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    ctx.reconcile_lost(store)?;
    let mut board = store.board(all)?;
    headwork::ops::console::live_only(&mut board);
    if json {
        let value = headwork::ops::board_json::board_value(ctx.home, ctx.config, store, board)?;
        json_out(out, &value)?;
    } else {
        for entry in &mut board.tasks {
            entry.task.effort = Some(effort::of_task(ctx.home, ctx.config, &entry.task));
        }
        out.write_all(headwork::ops::digest::section(store, ctx.config).as_bytes())?;
        let waiting = headwork::ops::gate::waiting_tasks(ctx.home, &ctx.config.gates);
        let kanban = headwork::ops::kanban::kanban(
            store,
            &ctx.config.usage,
            &waiting,
            &headwork_core::kanban::Options {
                analysis_queue: headwork::ops::analysis_runner::queue(store, ctx.config)?,
                ..headwork_core::kanban::Options::default()
            },
        )?;
        if items {
            out.write_all(render::items(&kanban).as_bytes())?;
            out.write_all(b"\n")?;
        }
        out.write_all(
            render::board_with(
                &board,
                &ctx.config.usage,
                headwork::ops::gate::board_line(ctx.home, &ctx.config.gates).as_deref(),
                &render::stage_names(&kanban),
            )
            .as_bytes(),
        )?;
        writeln!(
            out,
            "{}",
            headwork::ops::limits::line(&kanban.wip(store.column_limits()?))
        )?;
        if let Some(line) = headwork::ops::limits::per_project_line(
            ctx.config.dispatch.max_in_progress_per_project,
            &store.in_progress_held_by_project()?,
        ) {
            writeln!(out, "{line}")?;
        }
        if !kanban.unread.is_empty() {
            writeln!(
                out,
                "
unread results: {}",
                kanban.unread.len()
            )?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn limit_command(
    store: &mut Store,
    json: bool,
    action: Option<LimitAction>,
    out: &mut impl Write,
) -> Result<ExitCode> {
    match action.unwrap_or(LimitAction::Show) {
        LimitAction::Show => headwork::ops::limits::show(store, json, out)?,
        LimitAction::Set { column, limit } => {
            store.set_column_limit(column, limit, Actor::User)?;
            writeln!(out, "{column}: limit {limit}")?;
        }
        LimitAction::Clear { column } => {
            if store.clear_column_limit(column, Actor::User)? {
                writeln!(out, "{column}: limit cleared")?;
            } else {
                writeln!(out, "{column}: no limit was set")?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn status_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    all: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    ctx.reconcile_lost(store)?;
    let waiting = headwork::ops::gate::waiting_tasks(ctx.home, &ctx.config.gates);
    let lines = headwork::ops::status::status_waiting(store, all, &ctx.config.usage, &waiting)?;
    if json {
        json_out(out, &lines)?;
    } else {
        out.write_all(headwork::ops::digest::section(store, ctx.config).as_bytes())?;
        out.write_all(render::statuses(&lines).as_bytes())?;
        writeln!(
            out,
            "{}",
            headwork::ops::limits::line(&headwork::ops::kanban::wip(store)?)
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

fn log(
    store: &Store,
    ctx: &Ctx<'_>,
    name: Option<String>,
    limit: u32,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let task = match name {
        Some(name) => match store.find_task(&name)? {
            Some(task) => Some(task.id),
            None => bail!("no task named `{name}`"),
        },
        None => None,
    };
    let mut events = store.events_without(EventFilter { task, limit }, &[EVENT_ITEM_TOOL_CALL])?;
    for event in &mut events {
        if event.kind != "task-created"
            || !event
                .data
                .get("effort")
                .is_some_and(serde_json::Value::is_null)
        {
            continue;
        }
        if let Some(id) = event.task_id {
            let found = store.task(id)?;
            event.data["effort"] = serde_json::json!(effort::of_task(ctx.home, ctx.config, &found));
        }
    }
    if json {
        json_out(out, &events)?;
    } else {
        out.write_all(render::events(&events).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn refuse_removed_spawn_flags(args: &SpawnArgs) -> Result<()> {
    let removed = [
        (
            args.removed_main.is_some(),
            "--main",
            "removed: a kind that is main-only for the project runs in its main checkout; pass that `--kind`",
        ),
        (
            args.removed_keep.is_some(),
            "--keep",
            "removed: a task closes when it is done; use `--ask-close` to be asked first",
        ),
        (
            args.removed_mode.is_some(),
            "--mode",
            "removed: workers always run in auto mode",
        ),
        (
            args.removed_close.is_some(),
            "--close",
            "replaced: pass `--ask-close` to be asked before closing; kind `silent` closes silently",
        ),
        (
            args.removed_decided_by.is_some(),
            "--decided-by",
            "removed: nobody records who chose the flags; leave it out",
        ),
        (
            args.removed_reason.is_some(),
            "--reason",
            "removed: nobody records why the flags were chosen; leave it out",
        ),
    ];
    for (given, flag, why) in removed {
        if given {
            bail!("`{flag}` is {why}");
        }
    }
    Ok(())
}

fn spawn_dependency(store: &Store, after: Option<&str>) -> Result<Option<TaskId>> {
    after
        .map(|name| {
            Ok(store
                .find_task(name)?
                .with_context(|| format!("no task named `{name}`"))?
                .id)
        })
        .transpose()
}

fn spawn_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    args: SpawnArgs,
    out: &mut impl Write,
) -> Result<ExitCode> {
    refuse_removed_spawn_flags(&args)?;
    let depends_on = spawn_dependency(store, args.after.as_deref())?;
    let kind = args.kind.unwrap_or_else(|| "task".to_owned());
    let project = ProjectName::new(args.project.clone())?;
    let in_main = ctx
        .config
        .project(&project)
        .is_some_and(|config| config.is_main_only(&kind));
    let flags = headwork::ops::flags::resolve(
        &kind,
        args.ask_close.then_some(CloseMode::Confirm),
        args.review,
        args.merge,
        headwork::ops::flags::merge_facts(ctx.config, &project),
    )?;
    let request = SpawnRequest {
        request: TaskRequest {
            project,
            slug: Slug::new(args.slug)?,
            kind,
            model: args.model,
            effort: args.effort,
            in_main,
            keep: false,
            close: flags.close,
            review: flags.review,
            decision: None,
            merge: flags.merge,
        },
        brief: &args.brief,
        depends_on,
        permission_mode: PermissionMode::Auto,
        epic: None,
        holds: TaskHolds::new(args.migration, args.scene.as_deref()),
    };
    let over = headwork::ops::limits::Overshoot::check(store)?;
    let spawned = ctx.with_env(|env| {
        reap(store, env)?;
        headwork::ops::backlog::spawn_linked(
            store,
            env,
            &request,
            args.backlog,
            headwork_core::backlog::MoveVia::Spawn,
        )
    })?;
    if args.merge.is_some() {
        store.set_task_merge(
            spawned.task.id,
            flags.merge,
            headwork_core::DecidedBy::User,
            Actor::User,
        )?;
    }
    let warning = over
        .map(|over| ctx.with_env(|env| over.record(store, env, "spawn", args.backlog)))
        .transpose()?;
    if args.json {
        json_out(
            out,
            &serde_json::json!({
                "task": spawned.task,
                "queue": spawned.pumped,
                "wip_over": warning,
            }),
        )?;
    } else {
        writeln!(out, "{} {}", spawned.task.name, spawned.task.state)?;
        if let Some(text) = &warning {
            writeln!(out, "{text}")?;
        }
        out.write_all(render::pumped(&spawned.pumped).as_bytes())?;
    }
    Ok(exit_for(&spawned.pumped))
}

fn backlog_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    args: BacklogArgs,
    out: &mut impl Write,
) -> Result<ExitCode> {
    use headwork::ops::backlog as list;
    let action = args.action.unwrap_or(BacklogAction::List(args.list));
    if !matches!(
        action,
        BacklogAction::List(_)
            | BacklogAction::Show { .. }
            | BacklogAction::Output {
                action: OutputAction::List { .. }
            }
    ) {
        let identity = Identity::resolve(ctx.home, store)?;
        if identity.is_unknown() {
            bail!(
                "HEADWORK_SESSION names a session headwork does not know, so who acts cannot be told: the backlog is \
                 changed only by a known session or the user; `headwork backlog list` still works"
            );
        }
    }
    match action {
        BacklogAction::List(filter) => backlog_list_command(store, &filter, out)?,
        BacklogAction::Show { id, json } => {
            let mut view = store.item_view(id)?;
            headwork::ops::outputs::mark_missing(&mut view.outputs);
            headwork::ops::dep_view::annotate(store, &mut view)?;
            if json {
                json_out(out, &view)?;
            } else {
                out.write_all(headwork::ops::ticket::render(&view).as_bytes())?;
            }
        }
        BacklogAction::Output { action } => backlog_output_command(store, ctx, action, out)?,
        ordering @ (BacklogAction::Depend { .. }
        | BacklogAction::Undepend { .. }
        | BacklogAction::Relate { .. }) => {
            backlog_order_command(store, ctx, ordering, out)?;
        }
        BacklogAction::Retry { id, json } => {
            let actor = Identity::resolve(ctx.home, store)?.actor();
            let retried = ctx.with_actor(actor, |env| {
                headwork::ops::resume_backlog::retry(store, env, id)
            })?;
            if json {
                json_out(out, &retried)?;
            } else {
                out.write_all(retried.text().as_bytes())?;
            }
        }
        BacklogAction::Analyze {
            ids,
            note,
            park,
            json,
        } => {
            let actor = Identity::resolve(ctx.home, store)?.actor();
            let results = ctx.with_actor(actor, |env| {
                list::analyze(store, env, &ids, (note.as_deref(), park))
            })?;
            if json {
                json_out(out, &results)?;
            } else {
                out.write_all(list::analyze_text(&results).as_bytes())?;
            }
        }
        BacklogAction::StartDeps { id, only, json } => {
            backlog_start_deps_command(store, ctx, id, only.as_deref(), json, out)?;
        }
        changing @ (BacklogAction::Add { .. }
        | BacklogAction::Done { .. }
        | BacklogAction::Start { .. }
        | BacklogAction::Later { .. }
        | BacklogAction::Cancel { .. }
        | BacklogAction::Block { .. }
        | BacklogAction::Unblock { .. }
        | BacklogAction::Reopen { .. }
        | BacklogAction::Edit { .. }) => backlog_change_command(store, ctx, changing, out)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn backlog_start_deps_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    id: i64,
    only: Option<&[i64]>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    use headwork::ops::backlog as list;
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let results = ctx.with_actor(actor, |env| list::start_deps(store, env, id, only))?;
    if json {
        json_out(out, &results)
    } else {
        Ok(out.write_all(list::start_deps_text(&results).as_bytes())?)
    }
}

fn backlog_output_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    action: OutputAction,
    out: &mut impl Write,
) -> Result<()> {
    use headwork::ops::outputs::{self, OutputRequest};
    match action {
        OutputAction::List { id, json } => {
            let mut found = store.item_outputs(id)?;
            outputs::mark_missing(&mut found);
            if json {
                json_out(out, &found)?;
            } else {
                let page = headwork::ops::ticket::render_outputs(&found);
                if page.is_empty() {
                    writeln!(out, "no outputs")?;
                } else {
                    out.write_all(page.as_bytes())?;
                }
            }
        }
        OutputAction::Backfill { apply, json } => {
            let actor = Identity::resolve(ctx.home, store)?.actor();
            let report = ctx.with_actor(actor, |env| outputs::backfill(store, env, apply))?;
            if json {
                json_out(out, &report)?;
            } else {
                out.write_all(report.text().as_bytes())?;
            }
        }
        OutputAction::Add {
            id,
            kind,
            title,
            body,
            body_file,
            path,
            url,
            meta,
            json,
        } => {
            let kind: headwork_core::backlog::OutputKind = kind.parse()?;
            let body = match body_file {
                Some(file) => Some(
                    std::fs::read_to_string(&file)
                        .with_context(|| format!("reading {}", file.display()))?,
                ),
                None => body,
            };
            let meta: Option<serde_json::Value> = meta
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .context("`--meta` is not JSON")?;
            let identity = Identity::resolve(ctx.home, store)?;
            let actor = identity.actor();
            let task_id = calling_task_id(store, &identity)?;
            let added = ctx.with_actor(actor, |env| {
                outputs::add(
                    store,
                    env,
                    &OutputRequest {
                        item_id: id,
                        task_id,
                        kind,
                        title: &title,
                        body: body.as_deref(),
                        path: path.as_deref(),
                        url: url.as_deref(),
                        meta: meta.as_ref(),
                        created_by: actor.as_str(),
                        replaces: headwork_store::Replaces::ByKind,
                    },
                )
            })?;
            if json {
                json_out(out, &added)?;
            } else {
                writeln!(
                    out,
                    "stored output {} ({}) on #{id}",
                    added.output.id, added.output.kind
                )?;
                if let Some(exported) = &added.exported {
                    writeln!(out, "{}", outputs::exported_line(exported))?;
                }
            }
        }
    }
    Ok(())
}

/// The task of the worker session `identity` names, so an output stored from the CLI replaces what its own MCP call would.
fn calling_task_id(store: &Store, identity: &Identity) -> Result<Option<i64>> {
    let Some((session, Role::Worker)) = identity.managed() else {
        return Ok(None);
    };
    Ok(store
        .hook_session(session)?
        .and_then(|row| row.task_id)
        .map(|task| task.0))
}

fn backlog_list_command(
    store: &Store,
    filter: &BacklogListArgs,
    out: &mut impl Write,
) -> Result<()> {
    let items = if filter.unread {
        headwork::ops::unread::list_unread(
            store,
            filter.project.as_deref(),
            filter.owner,
            filter.epic,
        )?
    } else {
        headwork::ops::backlog::list(
            store,
            filter.project.as_deref(),
            filter.owner,
            filter.status.as_deref(),
            filter.epic,
            filter.go,
        )?
    };
    if filter.json {
        json_out(out, &items)?;
    } else if items.is_empty() {
        writeln!(out, "no matching backlog items")?;
    } else {
        for item in &items {
            writeln!(out, "{}", item.line())?;
        }
    }
    Ok(())
}

#[expect(clippy::too_many_lines, reason = "one arm per backlog action")]
fn backlog_change_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    action: BacklogAction,
    out: &mut impl Write,
) -> Result<()> {
    use headwork::ops::backlog::{self as list, AddRequest};
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let act = |act: &mut dyn FnMut(&Env<'_>) -> Result<list::Change>| ctx.with_actor(actor, act);
    let (done, json) = match action {
        BacklogAction::Add {
            project,
            text,
            title,
            brief,
            brief_file,
            section,
            owner,
            not_before,
            due,
            notes,
            after,
            epic,
            parent,
            keep,
            loop_args,
            json,
        } => {
            let loop_spec = loop_args.change()?.for_new_item()?.map(Box::new);
            let brief = match brief_file {
                Some(path) => Some(
                    std::fs::read_to_string(&path)
                        .with_context(|| format!("reading {}", path.display()))?,
                ),
                None => brief,
            };
            let request = AddRequest {
                project,
                text,
                title,
                section,
                owner,
                not_before,
                due,
                notes,
                shape: headwork_store::ItemShape {
                    kind: epic.then_some(headwork_core::backlog::ItemKind::Epic),
                    parent,
                    after,
                    installed: Vec::new(),
                    plan: headwork_store::ItemPlan {
                        brief,
                        keep: keep.then_some(true),
                        loop_spec,
                        ..headwork_store::ItemPlan::default()
                    },
                },
            };
            (act(&mut |env| list::add(store, env, &request))?, json)
        }
        BacklogAction::Done { id, note, json } => (
            act(&mut |env| list::finish(store, env, id, note.as_deref()))?,
            json,
        ),
        BacklogAction::Start {
            id,
            now,
            keep,
            json,
        } => (
            act(&mut |env| {
                let mark = keep.then(|| list::mark_keep(store, env, id)).transpose()?;
                let started = if now {
                    list::start_now(store, env, id)
                } else {
                    list::start(store, env, id)
                };
                if let Some(mark) = mark
                    && started.is_err()
                {
                    list::undo_refused_keep(store, env, id, mark)?;
                }
                started
            })?,
            json,
        ),
        BacklogAction::Cancel { id, reason, json } => (
            act(&mut |env| list::cancel(store, env, id, reason.as_deref()))?,
            json,
        ),
        BacklogAction::Block {
            id,
            reason,
            note,
            json,
        } => (
            act(&mut |env| list::block(store, env, None, id, reason, Some(&note)))?,
            json,
        ),
        BacklogAction::Unblock { id, json } => {
            (act(&mut |env| list::unblock(store, env, id))?, json)
        }
        BacklogAction::Reopen { id, json } => (act(&mut |env| list::reopen(store, env, id))?, json),
        BacklogAction::Later { id, json } => (act(&mut |env| list::later(store, env, id))?, json),
        BacklogAction::Edit {
            id,
            text,
            title,
            project,
            section,
            owner,
            not_before,
            due,
            append,
            go,
            parent,
            no_parent,
            model,
            review,
            merge,
            close,
            effort,
            migration,
            scene,
            keep,
            loop_args,
            json,
        } => {
            let loop_change = loop_args.change()?;
            let plan = headwork_store::ItemPlan {
                migration: migration.map(|word| word == "on"),
                scene,
                keep: keep.map(|word| word == "on"),
                model: model.map(|model| model.as_str().to_owned()),
                review,
                merge,
                close,
                effort,
                ..headwork_store::ItemPlan::default()
            };
            let edit = headwork_store::BacklogEdit {
                text,
                title,
                project,
                section: section.map(|section| (section != "none").then_some(section)),
                owner,
                not_before: not_before.as_deref().map(date_or_none).transpose()?,
                due: due.as_deref().map(date_or_none).transpose()?,
                append,
                added: None,
                plan,
                loop_change,
                go: go.map(|word| word == "on"),
                parent: if no_parent {
                    Some(None)
                } else {
                    parent.map(Some)
                },
            };
            (act(&mut |env| list::edit(store, env, id, &edit))?, json)
        }
        BacklogAction::List(_)
        | BacklogAction::Show { .. }
        | BacklogAction::Output { .. }
        | BacklogAction::Depend { .. }
        | BacklogAction::Undepend { .. }
        | BacklogAction::Relate { .. }
        | BacklogAction::Analyze { .. }
        | BacklogAction::StartDeps { .. }
        | BacklogAction::Retry { .. } => {
            return Ok(());
        }
    };
    if json {
        json_out(out, &done)
    } else {
        Ok(out.write_all(done.text().as_bytes())?)
    }
}

fn backlog_order_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    action: BacklogAction,
    out: &mut impl Write,
) -> Result<()> {
    use headwork::ops::backlog as list;
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let act = |act: &mut dyn FnMut(&Env<'_>) -> Result<list::Change>| ctx.with_actor(actor, act);
    let (done, json) = match action {
        BacklogAction::Depend {
            id,
            on,
            installed,
            json,
        } => {
            let needs = if installed {
                headwork_core::backlog::DepNeeds::Installed
            } else {
                headwork_core::backlog::DepNeeds::Merged
            };
            (
                act(&mut |env| list::depend_needing(store, env, id, &on, needs))?,
                json,
            )
        }
        BacklogAction::Undepend { id, on, json } => {
            (act(&mut |env| list::undepend(store, env, id, on))?, json)
        }
        BacklogAction::Relate {
            id,
            see_also,
            duplicate_of,
            json,
        } => {
            let (other, relation) = match (see_also, duplicate_of) {
                (Some(other), None) => (other, headwork_core::backlog::Relation::SeeAlso),
                (None, Some(other)) => (other, headwork_core::backlog::Relation::DuplicateOf),
                _ => bail!("give one of --see-also and --duplicate-of"),
            };
            (
                act(&mut |env| list::relate(store, env, id, other, relation))?,
                json,
            )
        }
        BacklogAction::List(_)
        | BacklogAction::Show { .. }
        | BacklogAction::Output { .. }
        | BacklogAction::Add { .. }
        | BacklogAction::Done { .. }
        | BacklogAction::Start { .. }
        | BacklogAction::Analyze { .. }
        | BacklogAction::StartDeps { .. }
        | BacklogAction::Later { .. }
        | BacklogAction::Cancel { .. }
        | BacklogAction::Block { .. }
        | BacklogAction::Unblock { .. }
        | BacklogAction::Reopen { .. }
        | BacklogAction::Retry { .. }
        | BacklogAction::Edit { .. } => return Ok(()),
    };
    if json {
        json_out(out, &done)
    } else {
        Ok(out.write_all(done.text().as_bytes())?)
    }
}

fn date_or_none(text: &str) -> Result<Option<headwork_core::backlog::BacklogDate>> {
    if text == "none" {
        Ok(None)
    } else {
        Ok(Some(text.parse()?))
    }
}

fn queue_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    order: &[String],
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    if !order.is_empty() {
        let ids = order
            .iter()
            .map(|name| {
                store
                    .find_task(name)?
                    .map(|task| task.id)
                    .with_context(|| format!("no task named `{name}`"))
            })
            .collect::<Result<Vec<_>>>()?;
        store.set_queue_order(&ids, Actor::User)?;
    }
    let pumped = ctx.with_env(|env| {
        reap(store, env)?;
        refresh_dependencies(store, env, &*git_host(env.home))?;
        pump(store, env)
    })?;
    if json {
        json_out(out, &pumped)?;
    } else if pumped.is_empty() {
        writeln!(out, "the queue is empty")?;
    } else {
        out.write_all(render::pumped(&pumped).as_bytes())?;
    }
    Ok(exit_for(&pumped))
}

fn exit_for(pumped: &[Pumped]) -> ExitCode {
    if pumped
        .iter()
        .any(|p| matches!(p.outcome, Outcome::Failed { .. } | Outcome::Errored { .. }))
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn close_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    name: &str,
    force: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let task = store
        .find_task(name)?
        .with_context(|| format!("no task named `{name}`"))?;
    let identity = Identity::resolve(ctx.home, store)?;
    let actor = identity.actor();
    let own_task = match identity.session() {
        Some(own) => store.session_of(task.id)?.is_some_and(|s| s.id == own),
        None => false,
    };
    let report: CloseReport = ctx.with_actor(actor, |env| {
        let report = if force {
            close_forced(
                store,
                env,
                &*git_host(env.home),
                task.id,
                identity.session(),
            )?
        } else if actor == Actor::Worker && own_task {
            close_own(
                store,
                env,
                &*git_host(env.home),
                task.id,
                identity.session(),
            )?
        } else if task.keep && actor != Actor::Worker {
            release_and_close(
                store,
                env,
                &*git_host(env.home),
                task.id,
                identity.session(),
            )?
        } else {
            close(store, env, task.id, identity.session())?
        };
        if !report.left_to_launcher() {
            pump(store, env)?;
        }
        Ok(report)
    })?;
    if json {
        json_out(out, &report)?;
    } else {
        match &report.pending {
            None => match report
                .usage
                .as_ref()
                .filter(|usage| usage.tokens.total() > 0)
            {
                Some(usage) => writeln!(
                    out,
                    "{} {} · {} tokens",
                    report.name,
                    report.state,
                    headwork_core::usage::short_count(usage.tokens.total())
                )?,
                None => writeln!(out, "{} {}", report.name, report.state)?,
            },
            Some(pending) => writeln!(out, "{} {}: {pending}", report.name, report.state)?,
        }
    }
    Ok(if report.pending.is_none() || report.left_to_launcher() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn answer_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    ask: AskId,
    choice: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let report = ctx.with_actor(actor, |env| {
        let report = answer(store, env, ask, choice)?;
        pump(store, env)?;
        Ok(report)
    })?;
    if json {
        json_out(out, &report)?;
        return Ok(ExitCode::SUCCESS);
    }
    let task = report.task.as_deref().unwrap_or("no task");
    writeln!(out, "ask {} ({task}): {}", report.ask, report.answer)?;
    if let Some(did) = &report.did {
        writeln!(out, "{did}")?;
    }
    if let Some(session) = &report.session_gone {
        writeln!(
            out,
            "session {session} is gone; the resumed session sees the answer when it looks"
        )?;
    }
    match &report.close {
        None => {}
        Some(close) => match &close.pending {
            None => writeln!(out, "{} {}", close.name, close.state)?,
            Some(pending) => writeln!(out, "{} {}: {pending}", close.name, close.state)?,
        },
    }
    Ok(ExitCode::SUCCESS)
}

fn comment_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    action: CommentAction,
    out: &mut impl Write,
) -> Result<ExitCode> {
    match action {
        CommentAction::List { task, all, json } => {
            let task = task
                .map(|name| {
                    store
                        .find_task(&name)?
                        .map(|task| task.id)
                        .with_context(|| format!("no task named `{name}`"))
                })
                .transpose()?;
            let rows = store.listed_pr_comments(task, all)?;
            if json {
                let listed: Vec<_> = rows
                    .iter()
                    .map(|row| {
                        serde_json::json!({
                            "id": row.id, "task": row.task.0, "pr": row.pr_url, "number": row.pr_number,
                            "kind": row.kind.as_str(), "author": row.author, "state": comment_state_word(row),
                            "body": row.body,
                        })
                    })
                    .collect();
                json_out(out, &listed)?;
                return Ok(ExitCode::SUCCESS);
            }
            for row in &rows {
                let body: String = row.body.chars().take(80).collect();
                writeln!(
                    out,
                    "{} PR #{} {} {} [{}] {}",
                    row.id,
                    row.pr_number,
                    row.kind,
                    row.author,
                    comment_state_word(row),
                    body.replace('\n', " ")
                )?;
            }
        }
        CommentAction::Dismiss { ids, note, json } => {
            let actor = Identity::resolve(ctx.home, store)?.actor();
            if actor == Actor::Worker {
                return Err(headwork::ops::refusal::Refusal::guard(
                    "a worker does not dismiss comments: they are the user's",
                )
                .into());
            }
            let done = store.dismiss_pr_comments(&ids, &note, actor)?;
            if json {
                json_out(
                    out,
                    &serde_json::json!({ "dismissed": done, "requested": ids }),
                )?;
                return Ok(ExitCode::SUCCESS);
            }
            for id in &ids {
                if done.contains(id) {
                    writeln!(out, "comment {id} dismissed")?;
                } else {
                    writeln!(
                        out,
                        "comment {id} left as it is: not a counting, unanswered comment that holds"
                    )?;
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn comment_state_word(row: &headwork_store::PrCommentRow) -> String {
    row.dismissed.map_or_else(
        || {
            if row.counts() {
                row.state().to_string()
            } else {
                format!("not counting ({})", row.skipped.as_deref().unwrap_or("?"))
            }
        },
        |reason| format!("dismissed ({reason})"),
    )
}

fn drop_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    findings: &[i64],
    note: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let dropped = ctx.with_actor(actor, |env| {
        headwork::ops::review_settle::drop_findings(store, env, findings, Some(note))
    })?;
    if json {
        json_out(out, &dropped)?;
        return Ok(ExitCode::SUCCESS);
    }
    for item in &dropped {
        writeln!(
            out,
            "finding {} of review {}: {} -> user-dropped",
            item.finding, item.review, item.from
        )?;
    }
    Ok(ExitCode::SUCCESS)
}

fn end_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    review: i64,
    note: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let ended = ctx.with_actor(actor, |env| {
        headwork::ops::review_settle::end_review(store, env, review, Some(note))
    })?;
    if json {
        json_out(out, &ended)?;
        return Ok(ExitCode::SUCCESS);
    }
    writeln!(
        out,
        "review {}: {} -> {}; dropped findings: {}",
        ended.review,
        ended.from,
        ended.to,
        if ended.dropped.is_empty() {
            "none".to_owned()
        } else {
            ended
                .dropped
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        }
    )?;
    Ok(ExitCode::SUCCESS)
}

fn self_exit_command(
    home: &Home,
    task: TaskId,
    session: &str,
    after: u32,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let end = standalone(home, Actor::Worker, |store, env| {
        self_exit_after(store, env, task, session, after)
    })?;
    writeln!(out, "session {session}: {}", end.as_str())?;
    Ok(ExitCode::SUCCESS)
}

fn finish_command(home: &Home, task: TaskId, wait_pid: u32) -> Result<ExitCode> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let ctx = Ctx {
        home,
        config: &config,
        exe: &exe,
    };
    let report = ctx.with_env(|env| finish_after(&mut store, env, task, wait_pid))?;
    Ok(if report.pending.is_none() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Serves the session's MCP requests. `config.toml` is read again before each request, so a change (such as a new
/// `max_workers`) reaches a long-running server at its next call; a config that no longer parses leaves the last good
/// one in use.
fn mcp_command() -> Result<ExitCode> {
    let home = Home::locate()?;
    let mut config = home.load_config()?;
    let mut store = home.open_store()?;
    store
        .sync_projects(&config)
        .context("recording the configured projects")?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let git = git_host(&home);
    let identity = Identity::resolve_serving(&store)?;
    serve_lines(io::stdin().lock(), io::stdout().lock(), |message| {
        match home.reload_config() {
            Ok(fresh) if fresh != config => {
                store
                    .sync_projects(&fresh)
                    .context("recording the configured projects")?;
                config = fresh;
            }
            Err(error) if home.is_eval() => {
                return Ok(headwork::ops::mcp::refused(message, &error));
            }
            Ok(_) | Err(_) => {}
        }
        let host = host_for(&home, &config)?;
        let env = Env {
            home: &home,
            config: &config,
            host: host.as_ref(),
            exe: &exe,
            actor: Actor::User,
        };
        let mut server = Server::new(&mut store, env, git.as_ref(), identity.clone());
        server.respond(message)
    })?;
    Ok(ExitCode::SUCCESS)
}

fn mcp_missing_command(out: &mut impl Write) -> Result<ExitCode> {
    let session = std::env::var(headwork_adapters::runtime::ENV_SESSION)
        .context("HEADWORK_SESSION is not set: this is not a headwork session")?;
    let home = Home::locate()?;
    let store = home.open_store()?;
    let Some(row) = store.hook_session(&session)? else {
        bail!("session {session} is not known to headwork");
    };
    let outcome = Err(headwork::ops::mcp_missing::REPORTED_MISSING.to_owned());
    headwork::ops::mcp_missing::record(&store, Actor::Worker, &row, &outcome)?;
    writeln!(
        out,
        "headwork noted that the MCP server is missing for this session. Say it in one line in your reply, or to \
         your lead if you have one, then stop."
    )?;
    Ok(ExitCode::SUCCESS)
}

/// The relay Claude starts: it serves through an inner `mcp --serve` started from the program the session's hooks
/// call (`HEADWORK_EXE`), else from this program.
fn relay_command() -> Result<ExitCode> {
    let exe = match std::env::var_os(headwork_adapters::runtime::ENV_EXE) {
        Some(exe) if !exe.is_empty() => PathBuf::from(exe),
        _ => std::env::current_exe().context("finding the headwork program")?,
    };
    Relay::new(exe).serve(io::stdin().lock(), io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

/// A `--scene` value under the one scene rule; a blank value stays blank (a spawn reads it as none, an edit as "clear").
fn parse_scene_arg(text: &str) -> Result<String, headwork_core::backlog::SceneError> {
    headwork_core::backlog::check_scene(text).map(str::to_owned)
}

fn parse_tag(text: &str) -> Result<Version, String> {
    Version::from_tag(text)
        .ok_or_else(|| format!("`{text}` is not a release tag such as v2026.12.10.1"))
}

fn update_command(
    dir: &str,
    opts: &UpdateOptions,
    after_from: Option<&str>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let home = Home::locate()?;
    let config = home.load_config()?;
    let install_dir = home.expand(dir);
    let releases = Curl::discovered();
    let asset = headwork_adapters::release::asset_name()?;
    let host = host_for(&home, &config).ok();
    let env = UpdateEnv {
        home: &home,
        config: &config,
        releases: &releases,
        builds: &SystemBuilds,
        disks: &SystemDisks,
        clock: &SystemClock,
        install_dir: &install_dir,
        asset,
        actor: Actor::User,
        host: host.as_deref(),
    };
    if let Some(from) = after_from {
        let text = headwork::version::text();
        let this = ThisBuild {
            text: &text,
            release: headwork::version::release().and_then(Version::parse),
            commit: headwork::version::commit(),
        };
        let report = after(&env, from, this)?;
        if json {
            json_out(out, &report)?;
        } else {
            writeln!(out, "{report}")?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let report = update(&env, opts)?;
    if json {
        json_out(out, &report)?;
    } else {
        writeln!(out, "{report}")?;
    }
    Ok(if report.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

const fn release_options(dry_run: bool, no_update: bool) -> ReleaseOptions {
    ReleaseOptions {
        dry_run,
        update: !no_update,
    }
}

fn release_command(
    opts: ReleaseOptions,
    by: Actor,
    task: Option<TaskId>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let home = Home::locate()?;
    let config = home.load_config().inspect_err(|error| {
        if !opts.dry_run {
            let host = host_for(&home, &Config::default()).ok();
            tell_error(&home, host.as_deref(), by, task, error);
        }
    })?;
    let host = host_for(&home, &config).ok();
    let env = ReleaseEnv {
        home: &home,
        config: &config,
        github: &Gh::default(),
        clock: &SystemClock,
        host: host.as_deref(),
        by,
        task,
    };
    let install_dir = home.expand(headwork::ops::update::DEFAULT_DIR);
    let mut install = || {
        update(
            &UpdateEnv {
                home: &home,
                config: &config,
                releases: &Curl::discovered(),
                builds: &SystemBuilds,
                disks: &SystemDisks,
                clock: &SystemClock,
                install_dir: &install_dir,
                asset: headwork_adapters::release::asset_name()?,
                actor: Actor::User,
                host: host.as_deref(),
            },
            &UpdateOptions::default(),
        )
    };
    let mut say = |line: &str| {
        if !json {
            drop(writeln!(out, "{line}").and_then(|()| out.flush()));
        }
    };
    let report = release(&env, opts, &mut say, &mut install)?;
    if json {
        json_out(out, &report)?;
    } else {
        writeln!(out, "{report}")?;
    }
    Ok(if report.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn install_command(dir: &str, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    let source = std::env::current_exe().context("finding the headwork program")?;
    let Some(_lock) = UpdateLock::take_waiting(&home, LOCK_WAIT)? else {
        bail!(
            "an update is running ({} stayed taken for {} s); try again when it is done",
            home.root().join(headwork::ops::update::LOCK_FILE).display(),
            LOCK_WAIT.as_secs()
        );
    };
    let report = install(&source, &home.expand(dir), verify_installed)?;
    let (sessions, backup) = if home.root().join("state.db").exists() {
        let store = home.open_store_after_install(&report.target)?;
        let sessions = reload::classify(
            &store.live_sessions_with_event(reload::EVENT_BUILD)?,
            |exe| Stamp::of(exe).ok(),
        );
        (sessions, store.backup().map(ToString::to_string))
    } else {
        (Vec::new(), None)
    };
    if json {
        json_out(
            out,
            &serde_json::json!({ "install": report, "sessions": sessions, "backup": backup }),
        )?;
    } else {
        out.write_all(render::installed(&report, &sessions).as_bytes())?;
        if let Some(backup) = backup {
            writeln!(out, "{backup}")?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn verify_installed(target: &Path) -> Result<()> {
    let output = std::process::Command::new(target)
        .arg("--version")
        .output_logged()
        .with_context(|| format!("running {} --version", target.display()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && text.starts_with("headwork ") {
        Ok(())
    } else {
        bail!("{} --version printed {text:?}", target.display())
    }
}

/// Runs one hook. A session without `HEADWORK_SESSION` is unmanaged and allowed at once. A failure inside the hook
/// goes to stderr with exit code 1, which Claude shows without stopping the call; a tool call the guard did not answer in time is
/// refused ([`Unanswered::exit`]).
fn hook_command(event: HookEvent, split: bool, out: &mut impl Write) -> ExitCode {
    let Ok(session) = std::env::var(headwork_adapters::runtime::ENV_SESSION) else {
        return ExitCode::SUCCESS;
    };
    let root = hook_journal::journal_root().unwrap_or_default();
    let call = Arc::new(hook_journal::Call::new(root, event, &session));
    let answered = hook_journal::guard(&call, hook_journal::Limits::of(event), move |call| {
        answer_hook(event, split, &session, call)
    });
    match answered {
        Ok(reply) => {
            let stdout_ok = reply
                .stdout
                .is_none_or(|text| writeln!(out, "{text}").is_ok());
            let stderr_ok = reply
                .stderr
                .is_none_or(|text| writeln!(io::stderr().lock(), "{text}").is_ok());
            ExitCode::from(if stdout_ok && stderr_ok {
                reply.exit
            } else {
                1
            })
        }
        Err(error) => failed_hook(event, &error),
    }
}

/// Reports a hook that could not answer and ends with the code [`Unanswered::exit`] gives, or 3 when a failure that blocks
/// nothing could not even be told.
fn failed_hook(event: HookEvent, error: &Unanswered) -> ExitCode {
    let written = writeln!(io::stderr().lock(), "{}", error.told(event));
    let code = error.exit(event, event == HookEvent::PreToolUse && over_eval_home());
    ExitCode::from(if code == 1 && written.is_err() {
        3
    } else {
        code
    })
}

/// Whether this process runs over an eval home, as `HEADWORK_HOME` is written or as it resolves: there a tool call no rule
/// could judge is refused, since what failed may be the check that keeps the home to itself.
fn over_eval_home() -> bool {
    std::env::var(headwork::home::HOME_VAR)
        .is_ok_and(|path| headwork_core::sandbox::is_eval_home(&path))
        || Home::locate().is_ok_and(|home| home.is_eval())
}

/// Marks the input of a `session-start` that runs alone ([`SINGLE_START`]).
fn mark_single_start(input: &mut serde_json::Value) {
    if let Some(object) = input.as_object_mut() {
        object.insert(SINGLE_START.to_owned(), true.into());
    }
}

fn answer_hook(
    event: HookEvent,
    split: bool,
    session: &str,
    call: &hook_journal::Call,
) -> Result<headwork::ops::hook::HookReply> {
    let mut text = String::new();
    io::Read::read_to_string(&mut io::stdin().lock(), &mut text)
        .context("reading the hook's input")?;
    let mut input = parse_input(&text)?;
    if event == HookEvent::SessionStart && !split {
        mark_single_start(&mut input);
    }
    call.note_input(&input);
    let home = Home::locate()?;
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    let host = host_for_hook(&home, &config)?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let temp = std::env::temp_dir();
    let slots = LiveSlots {
        home: &home,
        exe: &exe,
    };
    let prs = git_host(&home);
    let probe = git_probe(&home);
    let env = HookEnv {
        home: &home,
        config: &config,
        host: host.as_ref(),
        git: probe.as_ref(),
        prs: prs.as_ref(),
        exe: &exe,
        temp: &temp,
        slots: &slots,
    };
    run_hook_within(&mut store, &env, event, session, &input, call.allowed())
}

/// What `rule test` decides.
struct RuleProbe<'a> {
    command: &'a str,
    edit: bool,
    task: Option<&'a str>,
    cwd: Option<PathBuf>,
    branch: Option<String>,
    background: bool,
}

fn rule_test(probe: &RuleProbe<'_>, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store.sync_projects(&config)?;
    let task = probe
        .task
        .map(|name| {
            store
                .find_task(name)?
                .with_context(|| format!("no task named `{name}`"))
        })
        .transpose()?;
    let host = host_for(&home, &config)?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let temp = std::env::temp_dir();
    let slots = LiveSlots {
        home: &home,
        exe: &exe,
    };
    let prs = git_host(&home);
    let env = HookEnv {
        home: &home,
        config: &config,
        host: host.as_ref(),
        git: &*git_probe(&home),
        prs: prs.as_ref(),
        exe: &exe,
        temp: &temp,
        slots: &slots,
    };
    let cwd = match (&probe.cwd, &task) {
        (Some(cwd), _) => cwd.clone(),
        (None, Some(task)) => Env {
            home: &home,
            config: &config,
            host: host.as_ref(),
            exe: &exe,
            actor: Actor::User,
        }
        .task_dir(task)?,
        (None, None) => std::env::current_dir()?,
    };
    let role = Role::Worker;
    let cwd = headwork::ops::slashed(&cwd);
    let mut scope = scope_for(
        &store,
        &env,
        role,
        task.as_ref(),
        &cwd,
        (!probe.edit).then_some(probe.command),
    )?;
    if !probe.edit {
        release_facts(&mut scope, &store, &env, probe.command)?;
    }
    if let Some(branch) = &probe.branch {
        scope.branch = Some(branch.clone());
    }
    let call = if probe.edit {
        ToolCall::Write {
            tool: "Edit",
            path: probe.command,
        }
    } else {
        ToolCall::Bash {
            command: probe.command,
            background: probe.background,
        }
    };
    let decision = check_tool(&scope, &call);
    let mode = match &decision {
        Decision::Deny(verdict) if config.hooks.enforces(verdict.rule) => "enforced",
        Decision::Rewrite(rewrite) if config.hooks.enforces(rewrite.rule) => "enforced",
        Decision::Deny(_) | Decision::Rewrite(_) => "shadow",
        Decision::Allow => "allowed",
    };
    if json {
        json_out(
            out,
            &serde_json::json!({ "role": role, "mode": mode, "result": decision }),
        )?;
    } else {
        match &decision {
            Decision::Allow => writeln!(out, "allow ({role})")?,
            Decision::Deny(verdict) => writeln!(
                out,
                "deny {} ({role}, {mode}): {}",
                verdict.rule, verdict.reason
            )?,
            Decision::Rewrite(rewrite) => writeln!(
                out,
                "rewrite {} ({role}, {mode}): {}",
                rewrite.rule, rewrite.command
            )?,
        }
    }
    Ok(match decision {
        Decision::Allow | Decision::Rewrite(_) => ExitCode::SUCCESS,
        Decision::Deny(_) => ExitCode::FAILURE,
    })
}

fn tick_loop_command(options: LoopOptions, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let mut cache = TickCache::default();
    tick_loop::run(
        &home,
        options,
        |store, config, pass, out| {
            store
                .sync_projects(config)
                .context("recording the configured projects")?;
            let ctx = Ctx {
                home: &home,
                config,
                exe: &exe,
            };
            let mode = TickMode {
                json: false,
                pass,
                stamped: true,
            };
            tick_command_timed(store, &ctx, mode, &mut cache, out).map(|(_, stages)| stages)
        },
        out,
    )
}

/// How one run of the tick prints and which stages it runs.
#[derive(Debug, Clone, Copy)]
struct TickMode {
    json: bool,
    pass: Pass,
    stamped: bool,
}

/// Runs one tick under a lock file, so two overlapping scheduler runs never act at once.
fn tick_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    mode: TickMode,
    cache: &mut TickCache,
    out: &mut impl Write,
) -> Result<ExitCode> {
    tick_command_timed(store, ctx, mode, cache, out).map(|(code, _)| code)
}

fn tick_command_timed(
    store: &mut Store,
    ctx: &Ctx<'_>,
    mode: TickMode,
    cache: &mut TickCache,
    out: &mut impl Write,
) -> Result<(ExitCode, Vec<StageTime>)> {
    let now = tick_lock::now_s();
    let _lock = match tick_lock::acquire(ctx.home.root(), now)? {
        Acquired::Held(lock) => lock,
        Acquired::Busy(stamp) => {
            return tick_busy(store, stamp, now, out).map(|code| (code, Vec::new()));
        }
    };
    tick_run(store, ctx, mode, cache, out)
}

fn tick_busy(
    store: &mut Store,
    stamp: Option<headwork_core::watch::TickStamp>,
    now: u64,
    out: &mut impl Write,
) -> Result<ExitCode> {
    if let Some(stamp) = stamp.filter(|stamp| stamp.hung(now)) {
        let held_min = now.saturating_sub(stamp.started_s) / 60;
        let detail = serde_json::json!({ "pid": stamp.pid, "held_min": held_min });
        store.raise_finding("tick-hung", FindingId::TickHung, None, &detail, Actor::Tick)?;
        writeln!(
            out,
            "tick-hung: the tick of process {} has held tick.lock for {held_min} min",
            stamp.pid
        )?;
        return Ok(ExitCode::FAILURE);
    }
    writeln!(out, "another tick is running")?;
    Ok(ExitCode::SUCCESS)
}

fn tick_run(
    store: &mut Store,
    ctx: &Ctx<'_>,
    mode: TickMode,
    cache: &mut TickCache,
    out: &mut impl Write,
) -> Result<(ExitCode, Vec<StageTime>)> {
    let TickMode {
        json,
        pass,
        stamped,
    } = mode;
    let began_at = stamped
        .then(headwork_store::local_time_now)
        .flatten()
        .and_then(|now| now.split(' ').nth(1).map(str::to_owned));
    let temp = std::env::temp_dir();
    let report = if ctx.home.is_sandbox() {
        let git = git_host(ctx.home);
        let slots = headwork::ops::waiting::FakeSlots::default();
        ctx.with_actor(Actor::Tick, |env| {
            tick_pass(
                store,
                &TickEnv {
                    env,
                    git: git.as_ref(),
                    disks: &headwork_adapters::disk::RoomyDisks,
                    temp: &temp,
                    limits: Limits::from_config(&ctx.config.watch),
                    updates: &headwork::ops::update::NoUpdates,
                    watch: &headwork::ops::update::NoWatch,
                    slots: &slots,
                    also_acting: &[],
                },
                pass,
                cache,
            )
        })?
    } else if ctx.home.is_eval() {
        let git = git_host(ctx.home);
        let slots = LiveSlots {
            home: ctx.home,
            exe: ctx.exe,
        };
        ctx.with_actor(Actor::Tick, |env| {
            tick_pass(
                store,
                &TickEnv {
                    env,
                    git: git.as_ref(),
                    disks: &headwork_adapters::disk::RoomyDisks,
                    temp: &temp,
                    limits: Limits::from_config(&ctx.config.watch),
                    updates: &headwork::ops::update::NoUpdates,
                    watch: &headwork::ops::update::NoWatch,
                    slots: &slots,
                    also_acting: &[],
                },
                pass,
                cache,
            )
        })?
    } else {
        let git = Gh::snapshotting();
        let updates = headwork::ops::update::Detached {
            home: ctx.home,
            exe: ctx.exe,
        };
        let live = LiveSlots {
            home: ctx.home,
            exe: ctx.exe,
        };
        let curl = Curl::discovered();
        let install_dir = ctx.home.expand(headwork::ops::update::DEFAULT_DIR);
        let watching = headwork::ops::update::Watching {
            releases: &curl,
            builds: &SystemBuilds,
            install_dir: &install_dir,
        };
        let slots = CachedSlots::new(&live);
        ctx.with_actor(Actor::Tick, |env| {
            tick_pass(
                store,
                &TickEnv {
                    env,
                    git: &git,
                    disks: &SystemDisks,
                    temp: &temp,
                    limits: Limits::from_config(&ctx.config.watch),
                    updates: &updates,
                    watch: &watching,
                    slots: &slots,
                    also_acting: &[],
                },
                pass,
                cache,
            )
        })?
    };
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::ticked(&report, began_at.as_deref()).as_bytes())?;
    }
    Ok((ExitCode::SUCCESS, report.stages))
}

fn schedule_command(install: bool, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::doctor::Probe;
    use headwork::ops::launchd::{self, Agent, SystemLaunchctl};
    use headwork::ops::schedule::{self, Schtasks};
    let platform = Platform::current();
    if let Some(reason) = platform.no_scheduler() {
        bail!("{reason}");
    }
    let home = Home::locate()?;
    let user_home = home.expand("~");
    let windows = platform == Platform::Windows;
    let report = if install {
        let installed = headwork::ops::install::installed_program(&home.expand("~"));
        let current = std::env::current_exe().context("finding the headwork program")?;
        let exe = schedule::program(&installed, &current);
        if windows {
            let launcher = headwork::ops::windowless::write_launcher(&exe)?;
            schedule::install(&Schtasks, &launcher, &schedule::current_user(), home.root())?
        } else {
            let mut programs = vec![exe.clone()];
            programs.extend(
                launchd::TICK_PROGRAMS
                    .iter()
                    .filter_map(|program| SystemProbe.which(program)),
            );
            let agent = Agent::new(
                &exe,
                &user_home,
                home.root(),
                launchd::agent_path(&programs),
            );
            launchd::install(&SystemLaunchctl, &agent)?
        }
    } else if windows {
        schedule::uninstall(&Schtasks)?
    } else {
        launchd::uninstall(&SystemLaunchctl, &launchd::plist_path(&user_home))?
    };
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::scheduled(&report).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn launch_command(
    home: &Home,
    task: i64,
    session: &str,
    (fresh, crash): (bool, bool),
) -> Result<ExitCode> {
    let mode = if fresh {
        StartMode::Fresh { crash }
    } else {
        StartMode::New
    };
    let code = headwork::ops::launch::launch(home, TaskId(task), session, mode)?;
    let code = code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1);
    Ok(ExitCode::from(code))
}

fn flow_check_command(name: Option<&str>, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    let config = home.load_config()?;
    let mut reports = headwork::ops::flows::check_all(home.root(), &config.models.allowed);
    if let Some(name) = name {
        reports.retain(|report| report.name == name);
        if reports.is_empty() {
            anyhow::bail!("no flow `{name}`");
        }
    }
    if json {
        json_out(out, &reports)?;
    } else {
        out.write_all(render::flows_checked(&reports).as_bytes())?;
    }
    Ok(
        if reports.iter().all(headwork::ops::flows::FlowReport::ok) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn config_command(action: &ConfigAction, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    match action {
        ConfigAction::Check { json } => {
            let report = headwork::ops::config_file::check(&home);
            if *json {
                json_out(out, &report)?;
            } else {
                out.write_all(report.to_string().as_bytes())?;
            }
            Ok(if report.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        ConfigAction::Show {
            origin,
            defaults,
            json,
        } => config_show(&home, (*origin, *defaults, *json), out),
        ConfigAction::Reference => reference_command(out),
    }
}

fn project_command(action: ProjectAction, out: &mut impl Write) -> Result<ExitCode> {
    let home = Home::locate()?;
    match action {
        ProjectAction::Add { path, name } => {
            let line = headwork::ops::project::add(&home, path.as_deref(), name.as_deref())?;
            out.write_all(line.as_bytes())?;
        }
        ProjectAction::Remove { name } => {
            let line = headwork::ops::project::remove(&home, &name)?;
            out.write_all(line.as_bytes())?;
        }
        ProjectAction::List { json } => {
            let projects = headwork::ops::project::list(&home)?;
            if json {
                json_out(out, &projects)?;
            } else {
                for project in projects {
                    writeln!(
                        out,
                        "{}	{}	{}",
                        project.name,
                        project.main,
                        project.detected.join("; ")
                    )?;
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn reference_command(out: &mut impl Write) -> Result<ExitCode> {
    out.write_all(headwork::ops::reference::render(&Cli::command())?.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn config_show(
    home: &Home,
    (origin, defaults, json): (bool, bool, bool),
    out: &mut impl Write,
) -> Result<ExitCode> {
    if defaults {
        let keys = headwork::ops::config_file::show_defaults(home)?;
        if json {
            json_out(out, &keys)?;
        } else {
            for key in keys {
                writeln!(out, "{}	{}	{}", key.key, key.layer, key.value)?;
            }
        }
    } else if origin {
        let keys = headwork::ops::config_file::show_origins(home)?;
        if json {
            json_out(out, &keys)?;
        } else {
            for key in keys {
                writeln!(out, "{}\t{}\t{}", key.key, key.layer, key.value)?;
            }
        }
    } else {
        let text = headwork::ops::config_file::read_text(home)?;
        if json {
            json_out(out, &serde_json::json!({ "config": text }))?;
        } else {
            out.write_all(text.as_bytes())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn release_notes_command(
    from_tag: &str,
    to: &str,
    no_store: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let store = if no_store {
        None
    } else {
        let home = Home::locate()?;
        let path = home.store_path();
        if path.exists() {
            Some(Store::open_read_only(&path)?)
        } else {
            None
        }
    };
    let text = headwork::ops::release_notes::notes(Path::new("."), from_tag, to, store.as_ref())?;
    out.write_all(text.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn restore_command(copy: Option<PathBuf>, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::store_backup::{folder, list, now_ms, restore};
    let home = Home::locate()?;
    let folder = folder(&home, &home.load_config()?);
    let Some(copy) = copy else {
        let found = list(&folder);
        if json {
            json_out(out, &found)?;
        } else if found.is_empty() {
            writeln!(out, "no copies in {}", folder.display())?;
        } else {
            for found in &found {
                writeln!(out, "{}", folder.join(&found.name).display())?;
            }
        }
        return Ok(ExitCode::SUCCESS);
    };
    let _lock = match tick_lock::acquire(home.root(), tick_lock::now_s())? {
        Acquired::Held(lock) => lock,
        Acquired::Busy(_) => bail!("a tick is running: wait for it to end, then run restore again"),
    };
    let path = if copy.components().count() == 1 {
        folder.join(copy)
    } else {
        copy
    };
    let restored = restore(&path, &home.store_path(), now_ms())?;
    if json {
        json_out(out, &restored)?;
    } else {
        writeln!(out, "restored {}", restored.from.display())?;
        if let Some(kept) = &restored.kept_as {
            writeln!(out, "the replaced store is {}", kept.display())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn console_command(
    home: &Home,
    start: &ConsoleStart,
    here: bool,
    json: bool,
    (workspace, name): (Option<&str>, Option<&str>),
    out: &mut impl Write,
) -> Result<ExitCode> {
    if here {
        return match headwork::ops::console::run_here(home, start, workspace, name)? {
            ConsoleHere::Running(row) => {
                writeln!(
                    out,
                    "a {} runs already (session {}); use it, end it with /exit first, or start another with --new",
                    start.profile().name,
                    row.id
                )?;
                Ok(ExitCode::SUCCESS)
            }
            ConsoleHere::Exited(code) => Ok(code
                .and_then(|code| u8::try_from(code).ok())
                .map_or(ExitCode::FAILURE, ExitCode::from)),
        };
    }
    let opened = standalone(home, Actor::User, |store, env| {
        headwork::ops::console::open(home, store, env.host, env.exe, start)
    })?;
    if json {
        json_out(out, &opened)?;
        return Ok(ExitCode::SUCCESS);
    }
    let line = match &opened {
        ConsoleOpened::Focused { session } => {
            format!("focused the {} (session {session})", start.profile().name)
        }
        ConsoleOpened::Running { session } => format!(
            "a {} runs already (session {session}) in a terminal headwork cannot focus; switch to it there",
            start.profile().name
        ),
        ConsoleOpened::Opened {
            workspace,
            surface,
            title,
        } => {
            format!(
                "opened {title} in workspace `{}` ({workspace}, surface {surface})",
                start.profile().workspace
            )
        }
    };
    writeln!(out, "{line}")?;
    Ok(ExitCode::SUCCESS)
}

fn control_session_command(
    home: &Home,
    role: Role,
    args: &ControlArgs,
    json: bool,
    out: &mut impl Write,
) -> Result<Option<ExitCode>> {
    use headwork::ops::control::{self, Ending};
    use headwork::ops::restart::SystemProcesses;
    let (restart, named) = match (&args.restart, &args.close) {
        (Some(named), _) => (true, named),
        (None, Some(named)) => (false, named),
        (None, None) => return Ok(None),
    };
    let name = Some(named.as_str()).filter(|named| !named.is_empty());
    let own = control::own_session();
    let verb = if restart { "restart" } else { "close" };
    if !args.now {
        let row = standalone(home, Actor::User, |store, _| {
            control::select(store, role, name, own.as_deref())
        })?;
        let action = if restart {
            control::Verb::Restart { fresh: args.fresh }
        } else {
            control::Verb::Close
        };
        let words = control::detached_args(role, &row.id, action);
        let pid = standalone(home, Actor::User, |store, env| {
            control::start_detached(store, env, &words)
        })?;
        writeln!(
            out,
            "{verb} of {} started (process {pid}); its output is in {}",
            row.rc_name,
            headwork::link::for_stdout(&home.root().join("control.log"))
        )?;
        return Ok(Some(ExitCode::SUCCESS));
    }
    let done = standalone(home, Actor::User, |store, env| {
        let row = control::select(store, role, name, own.as_deref())?;
        let ending = Ending::new(&SystemProcesses);
        if restart {
            control::restart(store, env, ending, role, &row, args.fresh)
        } else {
            control::close(store, env, ending, &row)
        }
    })?;
    finish_control(&done, json, out).map(Some)
}

fn finish_control(
    done: &headwork::ops::control::Restarted,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    if json {
        json_out(out, done)?;
    } else {
        writeln!(out, "{}", headwork::ops::control::render(done))?;
    }
    Ok(if done.problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn control_restart_command(
    home: &Home,
    now: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    use headwork::ops::control::{self, Ending};
    use headwork::ops::restart::SystemProcesses;
    if !now {
        let argv = [
            "control".to_owned(),
            "restart".to_owned(),
            "--now".to_owned(),
        ];
        let pid = standalone(home, Actor::User, |store, env| {
            control::start_detached(store, env, &argv)
        })?;
        writeln!(
            out,
            "control restart started (process {pid}); its output is in {}",
            headwork::link::for_stdout(&home.root().join("control.log"))
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    let done = standalone(home, Actor::User, |store, env| {
        control::restart_control(store, env, Ending::new(&SystemProcesses))
    })?;
    finish_control(&done, json, out)
}

fn control_command(
    home: &Home,
    new: bool,
    no_attach: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    store
        .sync_projects(&config)
        .context("recording the configured projects")?;
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let host = host_for(home, &config)?;
    let env = Env {
        home,
        config: &config,
        host: host.as_ref(),
        exe: &exe,
        actor: Actor::User,
    };
    let entered = headwork::ops::entry::enter(&env, &mut store, new, |step| {
        if !json {
            drop(writeln!(out, "{}", step.line()));
        }
    })?;
    let status = headwork::ops::entry::status(&mut store, &config)?;
    let inside_host = headwork::ops::entry::inside_host(std::env::var_os("ZELLIJ").as_deref());
    let attach = headwork::ops::entry::attach_plan(host.as_ref(), inside_host, no_attach, json);
    if json {
        json_out(
            out,
            &serde_json::json!({ "entered": entered, "status": status }),
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    out.write_all(status.render().as_bytes())?;
    headwork::ops::entry::finish(host.as_ref(), &attach, out)?;
    Ok(ExitCode::SUCCESS)
}

fn control_list_command(home: &Home, json: bool, out: &mut impl Write) -> Result<ExitCode> {
    let config = home.load_config()?;
    let mut store = home.open_store()?;
    let status = headwork::ops::entry::status(&mut store, &config)?;
    if json {
        json_out(out, &status)?;
    } else {
        out.write_all(status.render().as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn control_focus_command(
    home: &Home,
    title: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let entered = standalone(home, Actor::User, |store, env| {
        headwork::ops::entry::focus_title(store, env.host, title)
    })?;
    if json {
        json_out(out, &entered)?;
    } else {
        writeln!(out, "{}", entered.line())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn doctor_command(
    claude_dir: Option<PathBuf>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let home = Home::locate()?;
    let claude_dir = claude_dir.unwrap_or_else(|| home.claude_dir().to_path_buf());
    let exe = std::env::current_exe().context("finding the headwork program")?;
    let report = doctor(&Doctor {
        home: &home,
        exe: &exe,
        claude_dir: &claude_dir,
        probe: &SystemProbe,
        disks: &SystemDisks,
        host: headwork::ops::configured_host,
        platform: Platform::current(),
        smoke: std::env::var_os(headwork::ops::doctor::SMOKE_VAR).is_some_and(|value| value == "1"),
    });
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::doctored(&report).as_bytes())?;
    }
    Ok(if report.healthy() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn clean_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    options: CleanOptions,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let report = ctx.with_actor(actor, |env| clean(store, env, options))?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::cleaned(&report).as_bytes())?;
    }
    Ok(if report.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn reap_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    options: ReapOptions,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let actor = Identity::resolve(ctx.home, store)?.actor();
    let report = ctx.with_actor(actor, |env| reap_processes(store, env, options))?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::reaped(&report).as_bytes())?;
    }
    Ok(if report.failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn shadow_command(
    store: &Store,
    ctx: &Ctx<'_>,
    since: Option<&str>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let report = shadow_report(store, &ctx.config.hooks, since)?;
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(render::shadowed(&report).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

fn usage_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    options: &UsageOptions,
    read: Option<bool>,
    gaps: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    let ingested = read
        .map(|from_start| {
            let files = usage::transcripts(ctx.home.claude_dir());
            usage::ingest(store, &files, from_start)
        })
        .transpose()?;
    let mut report = usage::report(store, options, &ctx.config.usage)?;
    report.ingest = ingested;
    if json {
        let mut value = serde_json::to_value(&report)?;
        if gaps {
            value["gaps"] = serde_json::json!(usage::GAPS);
        }
        json_out(out, &value)?;
    } else {
        out.write_all(render::usage(&report).as_bytes())?;
        if gaps {
            out.write_all(render::usage_gaps(usage::GAPS).as_bytes())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn numbers_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    (since, read): (Option<&str>, bool),
    record: Option<i64>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    use headwork::ops::numbers;
    if read {
        usage::ingest(store, &usage::transcripts(ctx.home.claude_dir()), false)?;
    }
    let report = numbers::report(store, &ctx.config.usage, since)?;
    if let Some(item) = record {
        let week = numbers::last_finished(&report)?;
        let machine = ctx.config.machine.name.as_deref().unwrap_or("this machine");
        let title = format!("Weekly numbers {} on {machine}", week.week);
        let body = numbers::week_markdown(week);
        let meta = serde_json::json!({ "machine": machine, "week": week });
        let actor = Identity::resolve(ctx.home, store)?.actor();
        let added = ctx.with_actor(actor, |env| {
            headwork::ops::outputs::add(
                store,
                env,
                &headwork::ops::outputs::OutputRequest {
                    item_id: item,
                    task_id: None,
                    kind: headwork_core::backlog::OutputKind::Note,
                    title: &title,
                    body: Some(&body),
                    path: None,
                    url: None,
                    meta: Some(&meta),
                    created_by: actor.as_str(),
                    replaces: headwork_store::Replaces::SameTitle,
                },
            )
        })?;
        writeln!(
            out,
            "stored output {} `{title}` on #{item}",
            added.output.id
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    if json {
        json_out(out, &report)?;
    } else {
        out.write_all(numbers::markdown(&report).as_bytes())?;
    }
    Ok(ExitCode::SUCCESS)
}

struct Notes {
    home: Home,
    config: Config,
    store: Store,
    actor: Actor,
}

impl Notes {
    fn open() -> Result<Self> {
        let home = Home::locate()?;
        let config = home.load_config()?;
        let store = home.open_store()?;
        let actor = Identity::resolve(&home, &store)?.actor();
        Ok(Self {
            home,
            config,
            store,
            actor,
        })
    }
}

fn migrate_command(action: MigrateAction, out: &mut impl Write) -> Result<ExitCode> {
    use headwork::ops::migrate::{self as notes, ApplyOptions};
    match action {
        MigrateAction::Check { path, json } => {
            let checked = notes::check(&path.unwrap_or_else(|| PathBuf::from(".")))?;
            if json {
                json_out(out, &checked)?;
            } else {
                write!(out, "{checked}")?;
            }
            Ok(if checked.problems.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        MigrateAction::List { json, no_fetch } => {
            let n = Notes::open()?;
            let report = notes::report(&n.store, &n.home, &n.config, !no_fetch)?;
            if json {
                json_out(out, &report)?;
            } else {
                write!(out, "{report}")?;
            }
            Ok(ExitCode::SUCCESS)
        }
        MigrateAction::Show { note, json } => {
            let n = Notes::open()?;
            let report = notes::report(&n.store, &n.home, &n.config, false)?;
            let entry = report.find(&note)?;
            if json {
                json_out(out, entry)?;
            } else {
                write!(out, "{}", notes::describe(entry, &n.store, &n.config))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        MigrateAction::Apply {
            note,
            from,
            confirmed,
            machine,
            json,
        } => {
            let mut n = Notes::open()?;
            let options = ApplyOptions {
                machine,
                from,
                confirmed,
            };
            let outcome = notes::apply(&mut n.store, &n.home, &n.config, &note, &options, n.actor)?;
            if json {
                json_out(out, &outcome)?;
            } else {
                write!(out, "{outcome}")?;
            }
            Ok(ExitCode::from(outcome.exit_code()))
        }
        MigrateAction::Mark {
            note,
            state,
            reason,
        } => {
            let mut n = Notes::open()?;
            let said = notes::mark(
                &mut n.store,
                &n.home,
                &n.config,
                &note,
                state.into(),
                &reason,
                n.actor,
            )?;
            writeln!(out, "{said}")?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Subcommand)]
enum DispatchAction {
    /// Show whether dispatch runs or is paused, and what the pause holds back.
    Status {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Pause dispatch: nothing moves new work to in progress and nothing brings back stopped work.
    Pause {
        /// Why, shown wherever the pause is shown.
        #[arg(long)]
        note: Option<String>,
    },
    /// Resume dispatch and run the queue and the runners once.
    Resume,
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only the commands that start work are listed; every other command does not"
)]
const fn starts_work(command: &Command) -> bool {
    match command {
        Command::Spawn(_) => true,
        Command::Backlog(args) => matches!(
            args.action,
            Some(
                BacklogAction::Start { .. }
                    | BacklogAction::Analyze { .. }
                    | BacklogAction::StartDeps { .. }
                    | BacklogAction::Unblock { .. }
                    | BacklogAction::Retry { .. }
            )
        ),
        _ => false,
    }
}

fn dispatch_command(
    store: &mut Store,
    ctx: &Ctx<'_>,
    action: Option<DispatchAction>,
    json: bool,
    out: &mut impl Write,
) -> Result<ExitCode> {
    match action.unwrap_or(DispatchAction::Status { json }) {
        DispatchAction::Status { json: inner } => {
            out.write_all(headwork::ops::dispatch::status(store, json || inner)?.as_bytes())?;
        }
        DispatchAction::Pause { note } => {
            let text = headwork::ops::dispatch::pause(store, note.as_deref(), Actor::User)?;
            out.write_all(text.as_bytes())?;
        }
        DispatchAction::Resume => {
            let resumed = ctx.with_env(|env| headwork::ops::dispatch::resume(store, env))?;
            out.write_all(resumed.text.as_bytes())?;
            if !resumed.pumped.is_empty() {
                out.write_all(render::pumped(&resumed.pumped).as_bytes())?;
            }
            return Ok(exit_for(&resumed.pumped));
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod cli_parity;

#[cfg(test)]
mod git_probe_tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn hooks_over_an_eval_home_never_ask_the_git_host() {
        let url = "https://github.com/Ivan091/headwork/pull/1";
        let parent = Path::new("target");
        let eval = Home::at(Some(parent.join("headwork-eval/probe-test"))).unwrap();
        let asked = git_probe(&eval).pr_merged(url).unwrap_err();
        assert!(asked.contains("no other host is asked"), "{asked}");
        let sandbox = Home::at(Some(parent.join("headwork-dev/probe-test"))).unwrap();
        let asked = git_probe(&sandbox).pr_merged(url).unwrap_err();
        assert!(asked.contains("asks no git host"), "{asked}");
        let plain = Home::at(Some(parent.join("probe-test"))).unwrap();
        assert_eq!(format!("{:?}", git_probe(&plain)), "Git", "the real one");
    }
}

#[cfg(test)]
mod release_tests {
    #![expect(
        clippy::unwrap_used,
        reason = "tests fail loudly on an unexpected error"
    )]

    use super::*;

    #[test]
    fn the_command_line_reads_what_the_release_tool_starts() {
        for (actor, id) in [
            (Actor::Desk, None),
            (Actor::Console, None),
            (Actor::Worker, Some(TaskId(7))),
        ] {
            for update in [true, false] {
                let mut line = vec!["headwork".to_owned()];
                line.extend(headwork::ops::release::command_args(actor, id, update));
                let Command::Release {
                    no_update,
                    dry_run,
                    by,
                    task,
                    ..
                } = Cli::try_parse_from(line).unwrap().command
                else {
                    unreachable!("the release command")
                };
                let want = ReleaseOptions {
                    dry_run: false,
                    update,
                };
                assert_eq!(release_options(dry_run, no_update), want, "{actor:?}");
                assert_eq!((by, task.map(TaskId)), (actor, id), "who asked");
            }
        }
    }
}
