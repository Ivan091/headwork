//! Closed sets of words stored as text: task and machine states, models, actors.
//!
//! A word may have older spellings after `|`: they still parse, from a store, an environment or an event log written
//! before a rename or a removal, and are never written.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A word that is not one of an enum's known spellings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {kind} `{word}`{}", expected_list(.expected))]
pub struct UnknownWord {
    /// What was being parsed, such as "task state".
    pub kind: &'static str,
    /// The word that did not match.
    pub word: String,
    /// The spellings that would have parsed; empty when the set is open or not listed.
    pub expected: &'static [&'static str],
}

/// The words a closed set of text accepts, for error messages, `--help` and tool schemas.
pub trait Words {
    /// Every canonical spelling, in declaration order.
    const WORDS: &'static [&'static str];
}

/// Joins words as `a, b or c`.
#[must_use]
pub fn join_words(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

fn expected_list(words: &[&str]) -> String {
    if words.is_empty() {
        String::new()
    } else {
        format!("; expected {}", join_words(words))
    }
}

macro_rules! text_enum {
    (
        $(#[$doc:meta])*
        $name:ident, $kind:literal {
            $($(#[$vdoc:meta])* $variant:ident => $text:literal $(| $alias:literal)*,)+
        }
    ) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(
                $(#[$vdoc])*
                #[serde(rename = $text $(, alias = $alias)*)]
                $variant,
            )+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The stored spelling.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl $crate::vocabulary::Words for $name {
            const WORDS: &'static [&'static str] = &[$($text),+];
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.pad(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UnknownWord;

            fn from_str(word: &str) -> Result<Self, Self::Err> {
                match word {
                    $($text $(| $alias)* => Ok(Self::$variant),)+
                    other => Err($crate::vocabulary::UnknownWord {
                        kind: $kind,
                        word: other.to_owned(),
                        expected: <Self as $crate::vocabulary::Words>::WORDS,
                    }),
                }
            }
        }
    };
}

pub(crate) use text_enum;

text_enum!(
    /// Where a task is in its lifecycle (design section 2.3).
    TaskState, "task state" {
        /// Waiting for its dependency or the Fable approval.
        Queued => "queued",
        /// A pane and launcher are starting; no `SessionStart` seen yet.
        Spawning => "spawning",
        /// The session runs.
        Working => "working",
        /// The session waits on the user.
        NeedsUser => "needs_user",
        /// A pull request is open or a review was reported.
        InReview => "in_review",
        /// The pull request is merged.
        Merged => "merged",
        /// Pane, process tree and worktree are being removed.
        Closing => "closing",
        /// Everything is gone and verified.
        Closed => "closed",
        /// Dropped by the user; closing follows at once.
        Dropped => "dropped",
        /// The session never started.
        Failed => "failed",
        /// The process went away without `done` or a park.
        Interrupted => "interrupted",
        /// Reaching a safe point before a restart.
        Parking => "parking",
        /// Stopped for a restart, waiting for resume.
        Parked => "parked",
    }
);

impl TaskState {
    /// Whether the task still holds its name: every state but `closed`, as in the store's unique index. A dropped task
    /// keeps it until its worktree and pane are gone, so a new task cannot collide with them.
    #[must_use]
    pub const fn holds_name(self) -> bool {
        !matches!(self, Self::Closed)
    }

    /// Whether the task has a live or closing session.
    #[must_use]
    pub const fn has_session(self) -> bool {
        match self {
            Self::Spawning
            | Self::Working
            | Self::NeedsUser
            | Self::InReview
            | Self::Merged
            | Self::Closing
            | Self::Parking => true,
            Self::Queued
            | Self::Closed
            | Self::Dropped
            | Self::Failed
            | Self::Interrupted
            | Self::Parked => false,
        }
    }

    /// Whether the task holds a session, knowing whether its newest session is over (ended, gone, or never
    /// started): a task in `closing` whose session is over runs nothing and only waits on its worktree.
    #[must_use]
    pub const fn holds_session(self, session_over: bool) -> bool {
        self.has_session() && !(session_over && matches!(self, Self::Closing))
    }
}

text_enum!(
    /// Whether a task's lead asks the user before it closes.
    CloseMode, "close mode" {
        /// The lead asks the user for a go before it closes.
        Confirm => "confirm",
        /// The lead closes without asking the user.
        Silent => "silent",
        /// The lead closes without asking while the task is clean (its pull request merged, its review passed, no ask, job
        /// or part open), and asks otherwise (the default).
        AutoWhenClean => "auto-when-clean",
    }
);

impl CloseMode {
    /// The mode a task of this kind gets when none is named: a kind `silent` closes silently, as it did before the flag,
    /// and so does a kind `explore`, whose `Backlog` ask is its checkpoint; every other kind closes when clean.
    #[must_use]
    pub fn default_for(kind: &str) -> Self {
        if kind == crate::config::SILENT_KIND || kind == crate::config::EXPLORE_KIND {
            Self::Silent
        } else {
            Self::AutoWhenClean
        }
    }
}

text_enum!(
    /// Whether a task's worker merges its own pull request once the review passed and the gate is green.
    MergeMode, "merge mode" {
        /// The worker raises the `Merge` ask and the user merges (the default).
        Ask => "ask",
        /// The worker merges its own pull request without the `Merge` ask.
        Auto => "auto",
    }
);

#[expect(
    clippy::derivable_impls,
    reason = "text_enum! declares the derives and cannot mark a default variant"
)]
impl Default for MergeMode {
    fn default() -> Self {
        Self::Ask
    }
}

text_enum!(
    /// The machine-wide mode (design section 6).
    MachineMode, "machine mode" {
        /// Everything runs.
        Normal => "normal",
        /// A park is in progress; spawns and the queue refuse.
        Parking => "parking",
        /// Everything is stopped; safe to restart.
        Parked => "parked",
        /// A resume is in progress.
        Resuming => "resuming",
    }
);

/// Why a park cannot start or carry on in `mode`, or `None` when it can (`normal` begins one, `parking` carries one on).
/// Pure.
#[must_use]
pub const fn park_refusal(mode: MachineMode) -> Option<&'static str> {
    match mode {
        MachineMode::Normal | MachineMode::Parking => None,
        MachineMode::Parked => {
            Some("the machine is already parked; run `headwork resume` after the restart")
        }
        MachineMode::Resuming => Some("a resume is running; wait for it to finish"),
    }
}

/// Why a resume cannot start in `mode`, or `None` when it can. Pure.
#[must_use]
pub const fn resume_refusal(mode: MachineMode) -> Option<&'static str> {
    match mode {
        MachineMode::Parking => Some("a park is still running; wait for it to finish"),
        MachineMode::Normal | MachineMode::Parked | MachineMode::Resuming => None,
    }
}

text_enum!(
    /// A Claude model a session may run.
    Model, "model" {
        /// Lookups and trivial runs.
        Haiku => "haiku",
        /// Small tweaks and routine edits.
        Sonnet => "sonnet",
        /// Substantial or delicate work.
        Opus => "opus",
        /// Only with the user's approval.
        Fable => "fable",
    }
);

text_enum!(
    /// How much effort a Claude session spends (`claude --effort`).
    Effort, "effort" {
        /// The least effort.
        Low => "low",
        /// Moderate effort.
        Medium => "medium",
        /// High effort.
        High => "high",
        /// Higher than high.
        Xhigh => "xhigh",
        /// The most effort.
        Max => "max",
    }
);

text_enum!(
    /// Who caused an event.
    Actor, "actor" {
        /// A worker session.
        Worker => "worker",
        /// A person at the CLI.
        User => "user",
        /// The watchdog tick.
        Tick => "tick",
        /// A Claude Code hook.
        Hook => "hook",
        /// The console session, acting on the user's words in its pane (`headwork console`).
        Console => "console",
        /// The desk session, acting on the user's words in its pane (`headwork desk`).
        Desk => "desk",
    }
);

text_enum!(
    /// What kind of thing an ask waits on.
    AskKind, "ask kind" {
        /// A question with options.
        Question => "question",
        /// A review of a render, preview or pull request.
        Review => "review",
        /// A permission prompt.
        Permission => "permission",
        /// A decision the tool itself needs, such as a Fable approval.
        Tool => "tool",
        /// A wait for the user's free text, with no options; the user answers it by typing in the worker's pane.
        Input => "input",
    }
);

text_enum!(
    /// Where an ask is.
    AskState, "ask state" {
        /// Stored, not yet put to the user.
        Pending => "pending",
        /// Put to the user.
        Open => "open",
        /// Answered.
        Answered => "answered",
        /// Timed out.
        Expired => "expired",
        /// Replaced by a newer ask, for example after a resume.
        Superseded => "superseded",
    }
);

impl AskState {
    /// Whether the ask still waits on the user.
    #[must_use]
    pub const fn is_waiting(self) -> bool {
        matches!(self, Self::Pending | Self::Open)
    }
}

text_enum!(
    /// Where a session's process is.
    SessionState, "session state" {
        /// Launched, no `SessionStart` yet.
        Starting => "starting",
        /// Running.
        Live => "live",
        /// Ended normally.
        Ended => "ended",
        /// Vanished without an end.
        Gone => "gone",
    }
);

text_enum!(
    /// Where a registered long-running job is.
    JobState, "job state" {
        /// The process runs.
        Running => "running",
        /// A park asked it to stop and waits.
        Stopping => "stopping",
        /// Stopped for a restart; `resume` runs it again when it asked to be restarted.
        Parked => "parked",
        /// Finished.
        Done => "done",
        /// Could not be restarted.
        Failed => "failed",
    }
);

text_enum!(
    /// Why a `parked` job is parked.
    ParkCause, "park cause" {
        /// Headwork parked it; `resume` starts it again.
        Park => "park",
        /// A host or machine loss killed it; the tick and `resume` start it again.
        Lost => "lost",
        /// Its session stopped it on purpose; only a start by its id runs it again.
        Stopped => "stopped",
    }
);

/// The state a job moves to; a move into `parked` carries why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobMove {
    /// The process runs.
    Running,
    /// A park asked it to stop and waits.
    Stopping,
    /// Stopped, to wait for a start.
    Parked(ParkCause),
    /// Finished.
    Done,
    /// Could not be restarted.
    Failed,
}

impl JobMove {
    /// The state the job is in after the move.
    #[must_use]
    pub const fn state(self) -> JobState {
        match self {
            Self::Running => JobState::Running,
            Self::Stopping => JobState::Stopping,
            Self::Parked(_) => JobState::Parked,
            Self::Done => JobState::Done,
            Self::Failed => JobState::Failed,
        }
    }

    /// Why the job is parked; only a move into `parked` has one.
    #[must_use]
    pub const fn cause(self) -> Option<ParkCause> {
        match self {
            Self::Parked(cause) => Some(cause),
            Self::Running | Self::Stopping | Self::Done | Self::Failed => None,
        }
    }
}

text_enum!(
    /// Why a recap was written.
    RecapKind, "recap kind" {
        /// The session wrote it itself.
        Session => "session",
        /// The tool wrote it from the store because the session could not.
        Mechanical => "mechanical",
        /// Written as a task closed.
        Close => "close",
        /// Written when the tick found the session gone.
        Interrupted => "interrupted",
    }
);

text_enum!(
    /// The permission mode a session starts in, as `claude --permission-mode` spells it.
    PermissionMode, "permission mode" {
        /// Auto mode: a classifier reviews risky actions.
        Auto => "auto",
        /// Plan mode: read-only until a plan is approved.
        Plan => "plan",
        /// Every risky action asks.
        Default => "default",
        /// File edits pass without asking.
        AcceptEdits => "acceptEdits",
    }
);

text_enum!(
    /// Where a pull request is, as `prs.state` holds it.
    PullState, "pull request state" {
        /// Open, its gate running or done.
        Open => "open",
        /// Merged.
        Merged => "merged",
        /// Closed unmerged.
        Closed => "closed",
    }
);

text_enum!(
    /// How a pull request's checks stand, as `prs.checks_state` holds it.
    ChecksState, "checks state" {
        /// At least one check has not finished.
        Pending => "pending",
        /// Every check passed or was skipped.
        Passing => "passing",
        /// At least one check failed.
        Failing => "failing",
        /// No check reported.
        None => "none",
    }
);

text_enum!(
    /// The review decision of a pull request, as `prs.review_state` holds it.
    ReviewDecision, "review decision" {
        /// Approved.
        Approved => "approved",
        /// A reviewer asked for changes.
        ChangesRequested => "changes_requested",
        /// A review is required and none decided.
        ReviewRequired => "review_required",
        /// The repository asks for no review.
        None => "none",
    }
);

text_enum!(
    /// How a review ended, stored with its final summary on the review and on its ticket.
    ReviewOutcome, "review outcome" {
        /// The reviewer found nothing that needed a change, or every dispute was accepted.
        Approved => "approved",
        /// Findings were fixed and the fixes accepted.
        Fixed => "fixed",
        /// The review was cancelled before it finished.
        Dropped => "dropped",
        /// The review could not run to its end.
        Failed => "failed",
    }
);

text_enum!(
    /// Whether a pull request merges cleanly, as `prs.mergeable` holds it.
    Mergeable, "mergeable state" {
        /// It merges without conflicts.
        Mergeable => "mergeable",
        /// It conflicts with its base.
        Conflicting => "conflicting",
        /// The host has not worked it out yet.
        Unknown => "unknown",
    }
);

/// What the git host says about a pull request beyond its state, as the tick stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFacts {
    /// The title.
    pub title: Option<String>,
    /// The head branch.
    pub branch: Option<String>,
    /// The head commit.
    pub head_sha: Option<String>,
    /// How the checks stand.
    pub checks: ChecksState,
    /// The page of the checks.
    pub checks_url: Option<String>,
    /// The review decision.
    pub review: ReviewDecision,
    /// Whether it merges cleanly.
    pub mergeable: Mergeable,
    /// When it was merged (RFC 3339).
    pub merged_at: Option<String>,
}

impl Default for PrFacts {
    fn default() -> Self {
        Self {
            title: None,
            branch: None,
            head_sha: None,
            checks: ChecksState::None,
            checks_url: None,
            review: ReviewDecision::None,
            mergeable: Mergeable::Unknown,
            merged_at: None,
        }
    }
}

text_enum!(
    /// Where a review is (`docs/review-flows.md`, section 7).
    ReviewState, "review state" {
        /// The user asked for it; the lead has not started it.
        Requested => "requested",
        /// The reviewer lead runs the flow's nodes.
        Running => "running",
        /// The findings went to the implementing lead.
        Delivered => "delivered",
        /// The reviewer lead re-checks the fixes and weighs the disputes.
        Rechecking => "rechecking",
        /// Disputes an older build put to the user wait on them; no new review enters it.
        Asking => "asking",
        /// Finished.
        Done => "done",
        /// Ended before it finished: the lead closed or the user dropped the review part.
        Cancelled => "cancelled",
        /// Ended because its reviewer part died and could not be brought back.
        Failed => "failed",
    }
);

impl ReviewOutcome {
    /// How a review that ended in `end` turned out, from where its findings stand: a failed or cancelled review is
    /// `failed` or `dropped`, else `fixed` when a finding was fixed, else `approved`. A finding the user or the
    /// reviewer kept is fixed by the lead before a review can finish, so it ends as `fixed`.
    #[must_use]
    pub fn of(end: ReviewState, resolutions: &[Option<Resolution>]) -> Self {
        let any = |wanted: &[Resolution]| {
            resolutions
                .iter()
                .any(|found| found.is_some_and(|resolution| wanted.contains(&resolution)))
        };
        if end == ReviewState::Failed {
            Self::Failed
        } else if end == ReviewState::Cancelled {
            Self::Dropped
        } else if any(&[Resolution::Fixed, Resolution::FixAccepted]) {
            Self::Fixed
        } else {
            Self::Approved
        }
    }
}

impl ReviewState {
    /// Whether the review is still open: every state but `done`, `cancelled` and `failed`.
    #[must_use]
    pub const fn is_open(self) -> bool {
        !matches!(self, Self::Done | Self::Cancelled | Self::Failed)
    }
}

text_enum!(
    /// Where one node instance of a review round is.
    NodeState, "review node state" {
        /// Its inputs are done; it waits for the reviewer lead to take it.
        Ready => "ready",
        /// Handed to a subagent.
        Running => "running",
        /// Its findings or verdict are in.
        Done => "done",
        /// The subagent failed; the round goes on without it.
        Failed => "failed",
    }
);

impl NodeState {
    /// Whether the instance is over, its result in or given up.
    #[must_use]
    pub const fn is_over(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
}

text_enum!(
    /// How much a review finding weighs.
    Severity, "finding severity" {
        /// A defect with a concrete failing scenario.
        Important => "important",
        /// A minor issue.
        Nit => "nit",
        /// A doubt about the approach or the scope.
        Doubt => "doubt",
    }
);

text_enum!(
    /// What a verify node concluded about one finding.
    FindingVerdict, "finding verdict" {
        /// The finding holds.
        Confirmed => "confirmed",
        /// The finding may hold; it goes on.
        Plausible => "plausible",
        /// The finding does not hold; it is dropped.
        Rejected => "rejected",
    }
);

impl FindingVerdict {
    /// Whether a finding with this verdict reaches the implementing lead.
    #[must_use]
    pub const fn passes(self) -> bool {
        matches!(self, Self::Confirmed | Self::Plausible)
    }
}

text_enum!(
    /// Where a delivered finding stands between the implementing lead and the reviewer lead.
    Resolution, "finding resolution" {
        /// Delivered; the implementing lead has not answered it.
        Open => "open",
        /// The lead says it fixed it; the re-check is due.
        Fixed => "fixed",
        /// The re-check found the fix good.
        FixAccepted => "fix-accepted",
        /// The lead disputes it with a reason; the reviewer lead weighs it.
        Disputed => "disputed",
        /// The reviewer lead accepted the dispute.
        DisputeAccepted => "dispute-accepted",
        /// The re-check found the fix wanting; the finding is open again.
        FixRejected => "fix-rejected",
        /// The dispute went to the user (older builds only).
        Asked => "asked",
        /// The user kept the finding.
        UserKept => "user-kept",
        /// The user dropped the finding.
        UserDropped => "user-dropped",
        /// The reviewer kept the finding against the lead's dispute; the lead fixes it.
        ReviewerKept => "reviewer-kept",
        /// The reviewer accepted the dispute because it cites the brief or a recorded user decision and the line checks out.
        CitedAccepted => "cited-accepted",
    }
);

impl Resolution {
    /// Whether the finding waits on the implementing lead: open, its fix rejected, or kept by the user or the reviewer.
    #[must_use]
    pub const fn awaits_lead(self) -> bool {
        matches!(
            self,
            Self::Open | Self::FixRejected | Self::UserKept | Self::ReviewerKept
        )
    }

    /// Whether the finding is settled for good.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        matches!(
            self,
            Self::FixAccepted | Self::DisputeAccepted | Self::CitedAccepted | Self::UserDropped
        )
    }
}

text_enum!(
    /// A session's role.
    Role, "role" {
        /// A task session.
        Worker => "worker",
        /// The console: an on-demand session the user opens to steer headwork, with no task (`headwork console`).
        Console => "console",
        /// The desk: an on-demand general session with no task and no worktree (`headwork desk`).
        Desk => "desk",
    }
);

text_enum!(
    /// A hard rule a hook enforces; every decision in the event log names one.
    RuleId, "rule" {
        /// A session runs a command only the user runs (publish, upload, release, login).
        UserOnly => "user-only",
        /// A worker edits a file outside its worktree, the temp folder and the configured writable folders.
        WorkerEditOutside => "worker-edit-outside",
        /// A worker edits a file under one of its project's read-only paths.
        WorkerReadOnly => "worker-read-only",
        /// A worker commits on the default branch, or reaches it with a push that is not plain (forced, deleting, wide).
        WorkerDefaultBranch => "worker-default-branch",
        /// A worker pushes to a repository its project does not allow.
        WorkerPushRepo => "worker-push-repo",
        /// A worker force pushes without a lease, or leases a branch that is not its own task branch.
        WorkerForcePush => "worker-force-push",
        /// A worker uses a global delivery skill where its project names its own delivery command.
        WorkerGlobalSkill => "worker-global-skill",
        /// A worker starts a Fable subagent without the user's approval.
        WorkerFable => "worker-fable",
        /// A worker starts an Opus subagent without an `Opus because:` line in its prompt.
        SubagentOpus => "subagent-opus",
        /// A worker starts a long job in the background instead of registering it.
        WorkerLongJob => "worker-long-job",
        /// A worker runs cargo build, test, clippy or bench, or `check.sh`, outside `headwork gate run` or `heavy.sh`.
        HeavyUngated => "heavy-ungated",
        /// A commit or pull request text carries a `Claude-Session:` trailer or a claude.ai session link.
        SessionLinkAttribution => "session-link-attribution",
        /// A worker runs `git reset --soft` onto a remote-tracking ref (`origin/...`, `@{u}`), which a fetch moves under it.
        ResetSoftMoving => "reset-soft-moving",
        /// A worker or an explorer runs a writing `headwork backlog` subcommand (add, done, start, cancel, ...).
        WorkerBacklogCli => "worker-backlog-cli",
        /// A worker or an explorer runs `headwork hook ...` from its shell instead of leaving hooks to Claude Code.
        WorkerHookCli => "worker-hook-cli",
        /// A managed session starts a `claude` session without `--plugin-dir`, so it would run with no headwork hooks.
        ClaudePluginDir => "claude-plugin-dir",
        /// A worker runs an admin command of the headwork CLI (spawn, queue, park, close of another task...) or the
        /// MCP server (`headwork mcp`), directly or behind a launcher (`cmd /c`, `powershell -Command`, `Start-Process`,
        /// `iex`, `bash -c`) or a wrapper (`nice`, `timeout`, ...); changes `HEADWORK_HOME` for headwork (open to sandbox homes;
        /// a mention in a here-document body, or on a line whose only
        /// headwork commands are `headwork wait` or `headwork migrate check`, is not a change); writes
        /// `HEADWORK_SESSION` or `HEADWORK_ROLE` anywhere on the line, whatever the program, or removes one; hides a
        /// headwork command in a shell fed from stdin;
        /// nests launchers too deep to read; or runs `powershell -EncodedCommand`.
        WorkerAdmin => "worker-admin",
        /// A worker, a reviewer or an explorer uses the PowerShell tool instead of Bash.
        WorkerPowershell => "worker-powershell",
        /// A worker runs a git write (commit, push, reset...) against a folder outside its writable folders.
        WorkerGitOutside => "worker-git-outside",
        /// The console edits a file outside the scratchpad and the headwork `config.toml`.
        ConsoleEdit => "console-edit",
        /// The console commits, pushes, merges or rebases, or merges or opens a pull request.
        ConsoleGit => "console-git",
        /// The console runs a build tool or a heavy command.
        ConsoleBuild => "console-build",
        /// The console runs a project's delivery or worktree script.
        ConsoleDelivery => "console-delivery",
        /// The console runs an admin command of the headwork CLI instead of its matching tool.
        ConsoleAdmin => "console-admin",
        /// The desk edits a file inside a project's main checkout or a task worktree, or headwork's own store or token.
        DeskEdit => "desk-edit",
        /// The desk runs a git write in a project repository.
        DeskGit => "desk-git",
        /// The desk runs a build tool or a gate in a project checkout.
        DeskBuild => "desk-build",
        /// The desk runs a project's delivery or worktree script.
        DeskDelivery => "desk-delivery",
        /// The desk runs a user-only command of the headwork CLI or a publishing, upload, login or release command.
        DeskAdmin => "desk-admin",
        /// A question has fewer than two or more than four options.
        AskOptionCount => "ask-option-count",
        /// An option means "needs changes"; the user types changes instead.
        AskChangesOption => "ask-changes-option",
        /// Retired 2026-11-29: no check produces it; kept so events that hold it still read.
        AskRecommendedFirst => "ask-recommended-first",
        /// No push notification preceded the ask.
        AskPush => "ask-push",
        /// A review ask without the file sent first.
        AskReviewFile => "ask-review-file",
        /// An ask headed `Proposals` while the task has no stored round: the `proposals` tool writes the round first.
        ProposalsUnstored => "proposals-unstored",
        /// An ask headed `Proposals` whose options are not the three the `proposals` tool returned.
        ProposalsOptions => "proposals-options",
        /// A worker of an open task (working, in review or merged) stops with no way out: it is not done, no ask of it is
        /// open and nothing running will wake it.
        StopUnfinished => "stop-unfinished",
        /// Retired 2026-12-17: folded into `stop-unfinished`, whose refusal names the unwatched target; kept so events
        /// that hold it still read.
        StopWaitUnwatched => "stop-wait-unwatched",
        /// A worker stops although its pull request merged and its task has nothing left open, without calling `done`.
        StopMergedNotDone => "stop-merged-not-done",
        /// A worker stops after reporting `done` and the checked close of its task was refused.
        StopReportedDone => "stop-reported-done",
        /// A session ends its turn with a plain-text question.
        StopPlainQuestion => "stop-plain-question",
        /// A reviewer lead (a part of kind `review`) edits a file outside the scratchpad, or runs a git write or a build.
        ReviewerWrite => "reviewer-write",
        /// An explorer (a task of kind `explore`) edits a file outside the scratchpad and its `Writes:` paths, or runs a git
        /// or `gh pr` write.
        ExploreWrite => "explore-write",
        /// An explorer asks its `Backlog` or `Close` question while its report has open questions it has not asked.
        ExploreQuestionsUnasked => "explore-questions-unasked",
        /// A lead stops while the review the user asked for has not started.
        ReviewUnstarted => "review-unstarted",
        /// A reviewer lead stops while its review has a ready node or a resolution waits on its verdict.
        ReviewUnfinished => "review-unfinished",
        /// A task whose merge mode is `ask` runs `gh pr merge` or the project's delivery command without `--no-merge`
        /// before the user answered its `Merge` ask.
        MergeAskUnanswered => "merge-ask-unanswered",
        /// Retired 2026-12-09 (one merge flow): no check produces it; kept so events that hold it
        /// still read.
        MergeAutoDeletes => "merge-auto-deletes",
        /// A task on `merge: auto` runs `gh pr merge` while a comment of the user's on its pull requests is unanswered.
        MergeAutoComment => "merge-auto-comment",
        /// A loop merges its pull requests only with `headwork wait --merge`, which holds a risky or `merge: ask` one.
        MergeLoopUnchecked => "merge-loop-unchecked",
        /// A worker stops while a comment of the user's on its pull request is not yet delivered to it; the refusal
        /// delivers it.
        StopPrComment => "stop-pr-comment",
        /// A worker posts a comment, a review or a thread resolution on a pull request with raw `gh` instead of `pr_reply`.
        PrCommentRaw => "pr-comment-raw",
        /// A managed session dispatches headwork's release workflow or writes one of its releases with raw `gh`
        /// instead of the `release` tool.
        ReleaseRaw => "release-raw",
    }
);

/// Whether a deny by a rule blocks the call or is only logged as a would-deny event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleMode {
    /// The deny is logged and the call goes ahead (`headwork shadow-report` lists these).
    Log,
    /// The deny blocks the call.
    Enforce,
}

impl RuleId {
    /// Whether the rule was retired: it still parses so old events read, and nothing produces it.
    #[must_use]
    pub const fn is_retired(self) -> bool {
        matches!(
            self,
            Self::StopWaitUnwatched | Self::MergeAutoDeletes | Self::AskRecommendedFirst
        )
    }

    /// The rule's mode, set here and promoted by a reviewed change once `headwork shadow-report` shows it fires only on real
    /// breaches. `ask-push` and `review-unfinished` became `Enforce` on 2026-12-18
    /// (`docs/decisions/2026-12-18-settle-loudest-log-rules.md`); `worker-git-outside` stays `Log` until the user decides (backlog #354).
    #[must_use]
    pub const fn mode(self) -> RuleMode {
        match self {
            Self::AskOptionCount
            | Self::AskRecommendedFirst
            | Self::AskChangesOption
            | Self::AskReviewFile
            | Self::ProposalsUnstored
            | Self::ProposalsOptions
            | Self::WorkerGlobalSkill
            | Self::WorkerPushRepo
            | Self::WorkerReadOnly
            | Self::StopPlainQuestion
            | Self::UserOnly
            | Self::StopUnfinished
            | Self::StopReportedDone
            | Self::MergeLoopUnchecked
            | Self::StopMergedNotDone
            | Self::WorkerAdmin
            | Self::WorkerPowershell
            | Self::HeavyUngated
            | Self::WorkerHookCli
            | Self::ClaudePluginDir
            | Self::ConsoleEdit
            | Self::ConsoleGit
            | Self::ConsoleBuild
            | Self::ConsoleDelivery
            | Self::ConsoleAdmin
            | Self::DeskEdit
            | Self::DeskGit
            | Self::DeskBuild
            | Self::DeskDelivery
            | Self::DeskAdmin
            | Self::StopPrComment
            | Self::AskPush
            | Self::ReviewUnfinished
            | Self::SubagentOpus
            | Self::PrCommentRaw
            | Self::ReleaseRaw
            | Self::SessionLinkAttribution => RuleMode::Enforce,
            Self::WorkerEditOutside
            | Self::WorkerDefaultBranch
            | Self::WorkerForcePush
            | Self::WorkerFable
            | Self::WorkerLongJob
            | Self::ResetSoftMoving
            | Self::WorkerBacklogCli
            | Self::WorkerGitOutside
            | Self::StopWaitUnwatched
            | Self::ReviewerWrite
            | Self::ExploreWrite
            | Self::ExploreQuestionsUnasked
            | Self::ReviewUnstarted
            | Self::MergeAskUnanswered
            | Self::MergeAutoDeletes
            | Self::MergeAutoComment => RuleMode::Log,
        }
    }
}

text_enum!(
    /// A reconciliation the tick makes or a condition it reports; every tick finding in the event log names one.
    FindingId, "finding" {
        /// A task failed: its session did not start in time in any of its tries.
        SpawnTimeout => "spawn-timeout",
        /// A task whose session did not start in time was started once more.
        LaunchRetry => "launch-retry",
        /// An interrupted task whose session was lost was resumed by the tick, at any hour, unless it was lost again within an
        /// hour of its last reopening.
        AutoResume => "auto-resume",
        /// A running task's pane or launcher is gone.
        PaneLost => "pane-lost",
        /// A running pane carries a task label no task owns.
        OrphanPane => "orphan-pane",
        /// A working task has an open pull request.
        PrOpened => "pr-opened",
        /// A task's pull request was merged.
        PrMerged => "pr-merged",
        /// A task's pull request was closed without a merge.
        PrClosed => "pr-closed",
        /// A merged task's grace period ended and it started closing.
        MergedGrace => "merged-grace",
        /// A closing task still had processes, which the tick ended.
        LeftoverProcess => "leftover-process",
        /// A worktree could not be removed and the user is asked to keep or delete it.
        WorktreeRefused => "worktree-refused",
        /// Free disk space fell below the warning level.
        DiskWarn => "disk-warn",
        /// Free disk space fell below the stop level.
        DiskStop => "disk-stop",
        /// A working session made no move for too long.
        Stuck => "stuck",
        /// A queued task waits on a dependency that will never be merged.
        DeadDependency => "dead-dependency",
        /// More sessions are live than `[watch] many_sessions`; sessions are not capped, so this only tells.
        ManySessions => "many-sessions",
        /// A session runs an older rules version than the machine holds.
        RulesStale => "rules-stale",
        /// An ask waits on the user for too long.
        AskStale => "ask-stale",
        /// The tick asked the user about a task it cannot bring back or finish, or an error that lasts.
        NeedsYou => "needs-you",
        /// A starting session stopped at Claude Code's folder trust prompt and the user is asked.
        TrustPrompt => "trust-prompt",
        /// A review ended `failed` because its reviewer part could not be started or reopened; it stands while the
        /// lead is open and no newer review
        /// exists.
        ReviewFailed => "review-failed",
        /// A disputed finding was settled without the user: kept, or accepted on a citation, by the reviewer, or by the tick in
        /// a review an older build left asking.
        ReviewUnsettled => "review-unsettled",
        /// A reviewer part still open well after its review finished was closed by the tick, so its lead may finish.
        ReviewPartClosed => "review-part-closed",
        /// A review left `requested` with no reviewer part was cancelled (nothing left to review) or failed by the tick.
        ReviewNeverStarted => "review-never-started",
        /// A part is still open while its lead is closed, closing, dropped or failed.
        OrphanPart => "orphan-part",
        /// A host session an administrator console started cannot be reached, key `hidden-session:<name>`; it stands until
        /// the session is gone.
        HiddenSession => "hidden-session",
        /// A part's tab runs outside its lead's workspace (the user moved it).
        StrayTab => "stray-tab",
        /// The tick could not look at something it checks, such as the git host or a volume.
        TickError => "tick-error",
        /// A tick has held `tick.lock` for longer than the hung threshold, so later runs cannot start.
        TickHung => "tick-hung",
        /// `headwork update` failed in a way worth telling (deterministic, or transient from its third attempt); it
        /// stands until a later release installs. `update` raises and clears it, not the tick.
        UpdateFailed => "update-failed",
        /// `headwork release` ended without a release for a reason someone has to look at; it stands until a later one
        /// publishes or finds nothing new. `release` raises and clears it, not the tick.
        ReleaseFailed => "release-failed",
        /// A release newer than the installed build exists, key `update-available:<tag>`. The tick's poll raises it, once
        /// per release, and clears it when the installed build catches up; nothing is installed until the user asks for it.
        UpdateAvailable => "update-available",
        /// A `cpu` gate holder has held its slot for longer than `[gates] held_long_min` minutes.
        GateHeldLong => "gate-held-long",
        /// A process has waited for a gate slot for longer than `[gates] starved_min` minutes.
        GateStarved => "gate-starved",
        /// A migration note of a configured repository applies to this machine and is not applied or skipped yet.
        MigrationPending => "migration-pending",
        /// The epic runner blocked an epic for the user's decision after `[epics] max_replans` re-plans; it stands while
        /// the epic stays blocked with that note.
        EpicChurn => "epic-churn",
        /// The epic runner's newest step for an epic in progress failed (an `epic-runner-error` event not followed by
        /// `epic-runner-ok`), key `epic-runner-error:<epic>`; or the pass itself failed (events with a null epic), key
        /// `epic-runner-error:pass`. It stands until a pass of that epic, or a whole pass, goes through, so it covers
        /// errors that repeat; a one-shot spawn failure shows as the child's `task_lost` block.
        EpicRunnerError => "epic-runner-error",
        /// An epic child the runner skipped (`epic-child-skipped`) is still open with no task while its epic runs, key
        /// `epic-child-stalled:<item>`; the user starts it on the ticket.
        EpicChildStalled => "epic-child-stalled",
        /// An item a live task has held for longer than a day is still open with no task, key `item-held-long:<item>`.
        ItemHeldLong => "item-held-long",
        /// A plain item of an agent has been `in_progress` for over an hour with no live task and no open pull request, key
        /// `item-stranded:<item>`; it names the way out and moves nothing.
        ItemStranded => "item-stranded",
        /// The item runner's newest pass failed (an `item-runner-error` event not followed by `item-runner-ok`), key
        /// `item-runner-error`.
        ItemRunnerError => "item-runner-error",
        /// A working task that reported `done` and idled through the merged grace was closed by the tick.
        ReportedDone => "reported-done",
        /// A working task that reported `done` and idled through the merged grace is still open because the checked close
        /// refused it, key `reported-idle:<task>`.
        ReportedIdle => "reported-idle",
        /// A task whose pull request merged is still open after `[watch] merged_idle_min` minutes, because the tick's
        /// merged-grace close cannot take it (an ask, a job, a live part, a missing go, `keep`), key `merged-idle:<task>`.
        MergedIdle => "merged-idle",
        /// Dispatch has been paused for longer than `ops::dispatch::PAUSE_FINDING_DAYS` days, key `dispatch-paused-long`; it stands
        /// until dispatch resumes.
        DispatchPausedLong => "dispatch-paused-long",
        /// A `hook-failed` event fell in the last 30 minutes (a hook call failed, timed out or panicked), key `hook-failing`; it
        /// clears after 30 quiet minutes.
        HookFailing => "hook-failing",
    }
);

impl FindingId {
    /// Whether the finding is a failure or a stop that needs the user: the ones `[notify] push = "failures"` still pushes.
    /// Everything else is digest-only under that policy.
    #[must_use]
    pub const fn is_failure(self) -> bool {
        matches!(
            self,
            Self::SpawnTimeout
                | Self::PaneLost
                | Self::WorktreeRefused
                | Self::DiskStop
                | Self::DeadDependency
                | Self::TrustPrompt
                | Self::ReviewFailed
                | Self::TickError
                | Self::HiddenSession
                | Self::TickHung
                | Self::UpdateFailed
                | Self::ReleaseFailed
                | Self::GateStarved
                | Self::EpicChurn
                | Self::EpicRunnerError
                | Self::EpicChildStalled
                | Self::ItemRunnerError
                | Self::HookFailing
        )
    }
}

text_enum!(
    /// How a session sits in its workspace: alone in a pane, or as one tab among others.
    PlaceKind, "place kind" {
        /// A pane of its own.
        Pane => "pane",
        /// A tab: stacked on a pane that holds other sessions, or placed by the host in tabs mode.
        Tab => "tab",
    }
);

text_enum!(
    /// Whose tokens a usage row counts, fixed when the row is written (`docs/usage.md`, section 3).
    UsageRole, "usage role" {
        /// A lead task's session.
        Lead => "lead",
        /// A part of a lead.
        Part => "part",
        /// A plain worker task's session.
        Worker => "worker",
        /// A helper session a worker opened with `helper_tab`.
        Helper => "helper",
        /// A Claude session headwork did not start.
        Unmanaged => "unmanaged",
        /// The console session.
        Console => "console",
        /// The desk session.
        Desk => "desk",
    }
);

text_enum!(
    /// What `headwork usage` groups its totals by.
    UsageGroup, "usage grouping" {
        /// The task's project.
        Project => "project",
        /// The task, `<project>-<slug>`.
        Task => "task",
        /// The task's kind.
        Kind => "kind",
        /// The model that answered.
        Model => "model",
        /// The effort level of the turn.
        Effort => "effort",
        /// The usage role.
        Role => "role",
        /// The subagent type; the session itself is `main`.
        Agent => "agent",
        /// The session's folder.
        Folder => "folder",
        /// The UTC day.
        Day => "day",
        /// The Claude session.
        Session => "session",
        /// The usage role, main session against subagents.
        Delegation => "delegation",
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_park_starts_from_normal_and_carries_on_from_parking_only() {
        let table = [
            (MachineMode::Normal, false),
            (MachineMode::Parking, false),
            (MachineMode::Parked, true),
            (MachineMode::Resuming, true),
        ];
        for (mode, refused) in table {
            assert_eq!(park_refusal(mode).is_some(), refused, "park in {mode}");
        }
    }

    #[test]
    fn a_resume_is_refused_only_while_parking() {
        let table = [
            (MachineMode::Normal, false),
            (MachineMode::Parking, true),
            (MachineMode::Parked, false),
            (MachineMode::Resuming, false),
        ];
        for (mode, refused) in table {
            assert_eq!(resume_refusal(mode).is_some(), refused, "resume in {mode}");
        }
    }

    #[test]
    fn only_failures_push_under_the_failures_policy() {
        use crate::config::{NotifyConfig, NotifyPush};
        let failures = NotifyConfig {
            push: NotifyPush::Failures,
        };
        let all = NotifyConfig::default();
        for rule in [
            FindingId::TickError,
            FindingId::DeadDependency,
            FindingId::TrustPrompt,
        ] {
            assert!(failures.pushes(rule), "{rule} is a failure");
        }
        for rule in [
            FindingId::Stuck,
            FindingId::RulesStale,
            FindingId::MergedIdle,
            FindingId::ReportedIdle,
        ] {
            assert!(!failures.pushes(rule), "{rule} is digest-only");
            assert!(all.pushes(rule), "{rule} pushes by default");
        }
    }

    #[test]
    fn a_review_outcome_follows_the_end_state_then_the_strongest_resolution() {
        use Resolution::{
            DisputeAccepted, FixAccepted, FixRejected, Fixed, Open, ReviewerKept, UserKept,
        };
        use ReviewOutcome::{Approved, Dropped, Failed};
        let done = ReviewState::Done;
        let table: [(ReviewState, &[Option<Resolution>], ReviewOutcome); 11] = [
            (ReviewState::Failed, &[Some(UserKept)], Failed),
            (ReviewState::Cancelled, &[Some(Fixed)], Dropped),
            (done, &[], Approved),
            (done, &[Some(DisputeAccepted), None], Approved),
            (done, &[Some(Open)], Approved),
            (done, &[Some(FixAccepted)], ReviewOutcome::Fixed),
            (done, &[Some(Fixed)], ReviewOutcome::Fixed),
            (
                done,
                &[Some(FixAccepted), Some(UserKept)],
                ReviewOutcome::Fixed,
            ),
            (done, &[Some(UserKept), Some(Fixed)], ReviewOutcome::Fixed),
            (done, &[Some(ReviewerKept)], Approved),
            (done, &[Some(FixRejected)], Approved),
        ];
        for (end, resolutions, expected) in table {
            assert_eq!(
                ReviewOutcome::of(end, resolutions),
                expected,
                "{end} {resolutions:?}"
            );
        }
    }

    #[test]
    fn every_spelling_round_trips() {
        for state in TaskState::ALL {
            assert_eq!(state.as_str().parse::<TaskState>(), Ok(*state), "{state}");
        }
        for model in Model::ALL {
            assert_eq!(model.as_str().parse::<Model>(), Ok(*model), "{model}");
        }
    }

    #[test]
    fn old_role_spellings_are_refused_and_new_ones_are_written() {
        for old in ["root", "orchestrator", "child"] {
            assert!(old.parse::<Role>().is_err(), "{old} role");
            assert!(old.parse::<Actor>().is_err(), "{old} actor");
        }
        assert!(
            "orchestrator".parse::<UsageRole>().is_err(),
            "orchestrator usage"
        );
        assert!("child-edit-outside".parse::<RuleId>().is_err(), "rule id");
        assert_eq!(Role::Worker.as_str(), "worker", "role written");
        assert_eq!("console".parse::<Role>(), Ok(Role::Console), "console role");
        assert_eq!(
            "console".parse::<Actor>(),
            Ok(Actor::Console),
            "console actor"
        );
        assert_eq!(
            "console".parse::<UsageRole>(),
            Ok(UsageRole::Console),
            "console usage"
        );
        assert_eq!("desk".parse::<Role>(), Ok(Role::Desk), "desk role");
        assert_eq!("desk".parse::<Actor>(), Ok(Actor::Desk), "desk actor");
        assert_eq!(
            "desk".parse::<UsageRole>(),
            Ok(UsageRole::Desk),
            "desk usage"
        );
        for rule in RuleId::ALL {
            assert_eq!(rule.as_str().parse::<RuleId>(), Ok(*rule), "{rule}");
        }
    }

    #[test]
    fn a_closing_task_whose_session_is_over_frees_its_slot() {
        assert!(
            TaskState::Closing.holds_session(false),
            "closing, session live"
        );
        assert!(
            !TaskState::Closing.holds_session(true),
            "closing, session over"
        );
        assert!(
            TaskState::Working.holds_session(true),
            "working keeps its slot until lost"
        );
        assert!(
            !TaskState::Queued.holds_session(false),
            "queued never holds one"
        );
    }

    #[test]
    fn unknown_word_errors_list_the_valid_values() {
        let error = "gpt".parse::<Model>().err().map(|e| e.to_string());
        assert_eq!(
            error.as_deref(),
            Some("unknown model `gpt`; expected haiku, sonnet, opus or fable"),
            "model error"
        );
        let error = "x".parse::<MergeMode>().err().map(|e| e.to_string());
        assert_eq!(
            error.as_deref(),
            Some("unknown merge mode `x`; expected ask or auto"),
            "two words"
        );
    }

    #[test]
    fn unknown_words_are_refused() {
        let error = "asleep".parse::<TaskState>();
        assert_eq!(
            error,
            Err(UnknownWord {
                kind: "task state",
                word: "asleep".to_owned(),
                expected: <TaskState as Words>::WORDS,
            }),
            "unknown state"
        );
    }

    #[test]
    fn only_closed_releases_the_name() {
        let releasing: Vec<_> = TaskState::ALL.iter().filter(|s| !s.holds_name()).collect();
        assert_eq!(
            releasing,
            [&TaskState::Closed],
            "only closed releases the name"
        );
    }
}
