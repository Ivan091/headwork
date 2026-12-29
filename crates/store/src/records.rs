//! Rows read back from the store.

use std::fmt;

use headwork_core::backlog::LoopSpec;
use headwork_core::process::{ProcessIdentity, RecordedPid};
use headwork_core::review::Level;
use headwork_core::{
    Actor, AskKind, AskState, ChecksState, CloseMode, Effort, MachineMode, MergeMode, Mergeable,
    Model, PermissionMode, PlaceKind, ProjectName, ReviewDecision, SessionState, Slug, TaskName,
    TaskShape, TaskSnapshot, TaskState,
};
use serde::{Serialize, Serializer};

/// A task's row id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TaskId(pub i64);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// An ask's row id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct AskId(pub i64);

fn serialize_display<T: fmt::Display, S: Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

/// A task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    /// The row id.
    pub id: TaskId,
    /// `<project>-<slug>`.
    #[serde(serialize_with = "serialize_display")]
    pub name: TaskName,
    /// The task kind.
    pub kind: String,
    /// The lifecycle state.
    pub state: TaskState,
    /// Where a parked or interrupted task returns.
    pub state_before_park: Option<TaskState>,
    /// The model.
    pub model: Model,
    /// The effort; the machine default when absent.
    pub effort: Option<Effort>,
    /// The permission mode its sessions start in.
    pub permission_mode: PermissionMode,
    /// A standing role.
    pub keep: bool,
    /// The improvement loop it works, taken from its backlog item at spawn.
    #[serde(skip)]
    pub loop_spec: Option<LoopSpec>,
    /// Whether its lead asks the user before it closes.
    pub close: CloseMode,
    /// Whether its worker merges its own pull request once the review passed and the gate is green.
    pub merge: MergeMode,
    /// The review planned for it, started at its first pull request or `done`.
    pub review_plan: Option<Level>,
    /// Runs in the main checkout.
    pub in_main: bool,
    /// The task it waits for.
    pub depends_on: Option<TaskId>,
    /// A lead, a part of a lead, or neither.
    pub shape: TaskShape<TaskId>,
    /// The Fable approval ask.
    pub fable_ask: Option<AskId>,
    /// The brief file.
    pub brief_path: String,
    /// The last report.
    pub last_report: Option<String>,
    /// When it was queued.
    pub queued_at: String,
    /// When it last changed.
    pub updated_at: String,
    /// The epic it was spun up to explore (`docs/backlog.md`, section 12), recorded once at spawn.
    pub epic: Option<i64>,
}

impl Task {
    /// The effort as shown next to the model: its word, or `?` when none is stored.
    #[must_use]
    pub fn effort_label(&self) -> String {
        self.effort
            .map_or_else(|| "?".to_owned(), |effort| effort.to_string())
    }

    /// The parts the lifecycle reads.
    #[must_use]
    pub const fn snapshot(&self) -> TaskSnapshot {
        TaskSnapshot {
            state: self.state,
            state_before_park: self.state_before_park,
            keep: self.keep,
        }
    }

    /// The project.
    #[must_use]
    pub const fn project(&self) -> &ProjectName {
        self.name.project()
    }

    /// The slug.
    #[must_use]
    pub const fn slug(&self) -> &Slug {
        self.name.slug()
    }
}

/// A configured project as the store knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectRow {
    /// The name.
    pub name: ProjectName,
    /// The main checkout.
    pub main_path: String,
    /// Still in the config and enabled.
    pub enabled: bool,
}

/// A task's latest session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionRow {
    /// The Claude session id.
    pub id: String,
    /// The process state.
    pub state: SessionState,
    /// The Remote Control name.
    pub rc_name: String,
    /// The host workspace.
    pub host_workspace: Option<String>,
    /// The host surface: the terminal tab the session runs in.
    pub host_surface: Option<String>,
    /// The host pane holding that surface, as placed.
    pub host_pane: Option<String>,
    /// A pane of its own or a tab, as placed.
    pub host_place: Option<PlaceKind>,
    /// The launcher process.
    pub launcher_pid: Option<u32>,
    /// The `claude` process.
    pub claude_pid: Option<u32>,
    /// The launcher's image and start time, read when it was recorded.
    pub launcher_identity: Option<ProcessIdentity>,
    /// `claude`'s image and start time, read when it was recorded.
    pub claude_identity: Option<ProcessIdentity>,
    /// When the pids were recorded, in seconds since the unix epoch.
    pub pids_at: Option<u64>,
    /// The last hook event.
    pub last_event_at: Option<String>,
    /// The exit code of `claude`, once it ended.
    pub exit_code: Option<i32>,
    /// The permission mode the session was last seen in, which a resume starts it in again.
    pub permission_mode: Option<PermissionMode>,
}

impl SessionRow {
    fn recorded(&self, pid: u32, identity: Option<&ProcessIdentity>) -> RecordedPid {
        RecordedPid {
            pid,
            identity: identity.cloned(),
            recorded_at: self.pids_at,
        }
    }

    /// The `claude` process as recorded, to judge against what runs under its pid now.
    #[must_use]
    pub fn claude(&self) -> Option<RecordedPid> {
        self.claude_pid
            .map(|pid| self.recorded(pid, self.claude_identity.as_ref()))
    }

    /// The launcher process as recorded, to judge against what runs under its pid now.
    #[must_use]
    pub fn launcher(&self) -> Option<RecordedPid> {
        self.launcher_pid
            .map(|pid| self.recorded(pid, self.launcher_identity.as_ref()))
    }

    /// Both recorded processes, `claude` first.
    #[must_use]
    pub fn processes(&self) -> Vec<RecordedPid> {
        self.claude().into_iter().chain(self.launcher()).collect()
    }
}

/// An ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AskRow {
    /// The row id.
    pub id: AskId,
    /// The task, if any.
    pub task_id: Option<TaskId>,
    /// What it waits on.
    pub kind: AskKind,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
    /// Where it is.
    pub state: AskState,
    /// The answer.
    pub answer: Option<String>,
    /// When it was created.
    pub created_at: String,
}

/// A task's pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrRow {
    /// The URL.
    pub url: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    /// How its checks stood when the tick last asked, none before it did.
    pub checks: Option<ChecksState>,
    /// Whether it merged cleanly when the tick last asked.
    pub mergeable: Option<Mergeable>,
    /// Its review decision when the tick last asked.
    pub review: Option<ReviewDecision>,
}

/// One task on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardTask {
    /// The task.
    #[serde(flatten)]
    pub task: Task,
    /// Its latest session.
    pub session: Option<SessionRow>,
    /// Its asks that still wait on the user.
    pub asks: Vec<AskRow>,
    /// Its latest pull request.
    pub pr: Option<PrRow>,
    /// The comments the user left on its pull requests that count, by state.
    pub pr_comments: crate::pr_comments::CommentCounts,
    /// For a queued task, the task it depends on and that state when that task is gone and never merges.
    pub dead_dependency: Option<String>,
    /// The tokens it spent (`docs/usage.md`); a lead's include its parts'.
    pub tokens: u64,
    /// The same by the model that spent them, for the estimate.
    #[serde(skip)]
    pub models: crate::usage::ByModel,
    /// Its open review, when it is the implementing lead of one.
    pub review: Option<crate::reviews::ReviewSummary>,
    /// Seconds since it was queued.
    pub age_s: u64,
    /// Where its improvement loop stands, when it is a loop that still runs.
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub loop_row: Option<crate::loop_cycles::LoopRow>,
}

/// The whole board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Board {
    /// The machine mode.
    pub machine: MachineMode,
    /// Whether dispatch runs or is paused.
    pub dispatch: crate::Dispatch,
    /// Tasks whose sessions work.
    pub live_workers: u32,
    /// Tasks whose sessions wait on the user, run nothing else and so stopped counting toward the In progress limit.
    pub waiting_workers: u32,
    /// Known projects.
    pub projects: Vec<ProjectRow>,
    /// Tasks, by project and queue order.
    pub tasks: Vec<BoardTask>,
    /// Asks without a task.
    pub other_asks: Vec<AskRow>,
    /// The tick findings that stand, oldest first.
    pub findings: Vec<crate::OpenFinding>,
    /// The console sessions that have not ended, newest first: sessions without a task (`headwork console`).
    pub console: Vec<SessionRow>,
    /// The desk sessions that have not ended, newest first (`headwork desk`).
    pub desk: Vec<SessionRow>,
}

/// An event from the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventRecord {
    /// The row id.
    pub id: i64,
    /// When.
    pub at: String,
    /// Who.
    pub actor: Actor,
    /// The task's row id.
    pub task_id: Option<TaskId>,
    /// The task's name.
    pub task: Option<String>,
    /// The session.
    pub session_id: Option<String>,
    /// The event type.
    #[serde(rename = "type")]
    pub kind: String,
    /// The details.
    pub data: serde_json::Value,
}

/// The failed attempts to remove a task's worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovalAttempts {
    /// Failed attempts so far.
    pub failures: u32,
    /// Seconds since the last failed attempt, if there was one.
    pub since_last_s: Option<u64>,
    /// What the last failed attempt said.
    pub last_error: Option<String>,
    /// When the last attempt failed, in seconds since 1970.
    pub last_at: Option<u64>,
}

/// A worktree recorded `kept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptWorktree {
    /// The task it was made for.
    pub task: TaskId,
    /// The folder.
    pub path: String,
    /// The recorded branch; empty for one its worker made without a new branch.
    pub branch: String,
    /// It is a helper worktree, not the task's own.
    pub helper: bool,
    /// Seconds since the last try to remove it.
    pub since_try_s: Option<u64>,
    /// Why the last try left it.
    pub last_error: Option<String>,
}

/// A task's worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorktreeRow {
    /// The folder.
    pub path: String,
    /// The branch.
    pub branch: String,
    /// `present`, `removing`, `removed` or `kept`.
    pub state: String,
    /// The worker made it itself with `git worktree add`; its branch is empty unless that command created it.
    pub self_made: bool,
}
