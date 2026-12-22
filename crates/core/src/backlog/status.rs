//! Stored backlog statuses (`docs/backlog.md`, section 10): the five statuses, the block an item carries while blocked,
//! the guard every move passes ([`transition`]) and what the end of a task does to the items linked to it
//! ([`on_task_end`]).
//!
//! Pure: the store gathers the facts, asks the guard and writes the row and its `backlog-moved` event together.

use std::fmt;
use std::str::FromStr;

use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Serialize, Serializer};

use crate::backlog::ItemKind;
use crate::vocabulary::text_enum;
use crate::{TaskState, UnknownWord};

text_enum!(
    /// Where an item stands, without the details a block carries.
    ItemStatus, "backlog status" {
        /// Wanted, not started.
        Backlog => "backlog",
        /// Spun up: a task works on it, or is about to.
        InProgress => "in_progress",
        /// Cannot move until something happens; the reason is stored.
        Blocked => "blocked",
        /// Finished.
        Done => "done",
        /// Not wanted any more; kept in the store, never exported. `dropped` is its spelling before 2026-11-27.
        Cancelled => "cancelled" | "dropped",
    }
);

impl ItemStatus {
    /// The statuses of an item still to finish: backlog, in progress and blocked.
    pub const OPEN: &'static [Self] = &[Self::Backlog, Self::InProgress, Self::Blocked];

    /// Whether the item is still to finish.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Backlog | Self::InProgress | Self::Blocked)
    }
}

text_enum!(
    /// Why an item is blocked.
    BlockReason, "block reason" {
        /// A dependency is not done.
        Depends => "depends",
        /// Its task was dropped or failed and the item is not done.
        TaskLost => "task_lost",
        /// Its task closed without finishing it.
        Partial => "partial",
        /// It needs the user's call.
        Decision => "decision",
        /// It waits for something outside, named in the note.
        Event => "event",
        /// A dependency was cancelled.
        DepCancelled => "dep_cancelled",
        /// The user put it off on purpose, for later; only the user resume it (`backlog unblock`).
        Paused => "paused",
        /// A dependency is paused.
        DepPaused => "dep_paused",
    }
);

impl BlockReason {
    /// Whether the block puts the item in the Paused column: paused itself, or waiting on a paused dependency. No
    /// automatic handler (grooming, planning, the item runner, resume, refine, the epic runner) picks or moves such an item, and the
    /// digest's "Needs you" leaves it out.
    #[must_use]
    pub const fn is_pause(self) -> bool {
        matches!(self, Self::Paused | Self::DepPaused)
    }

    /// Whether a dependency keeps the block: `depends`, `dep_cancelled` and `dep_paused`, which only headwork swaps for one
    /// another as the dependencies change.
    #[must_use]
    pub const fn is_dependency(self) -> bool {
        matches!(self, Self::Depends | Self::DepCancelled | Self::DepPaused)
    }

    /// Whether the user gives the reason by hand, so a new block of theirs may replace it and its note.
    #[must_use]
    pub const fn is_given_by_hand(self) -> bool {
        matches!(self, Self::Decision | Self::Event)
    }

    /// Whether the block waits on the user: a decision to make, a task lost, work left partial, a dependency cancelled.
    /// The digest lists these items under "Needs you" and the board puts them in its Needs you column; a block on an
    /// event, on a dependency not done yet or a pause waits on something else.
    #[must_use]
    pub const fn waits_on_user(self) -> bool {
        matches!(
            self,
            Self::Decision | Self::TaskLost | Self::Partial | Self::DepCancelled
        )
    }
}

text_enum!(
    /// The status an unblock returns a blocked item to.
    ReturnTo, "status before block" {
        /// Back to the backlog.
        Backlog => "backlog",
        /// Back in progress.
        InProgress => "in_progress",
    }
);

impl ReturnTo {
    /// The status this is.
    #[must_use]
    pub const fn status(self) -> ItemStatus {
        match self {
            Self::Backlog => ItemStatus::Backlog,
            Self::InProgress => ItemStatus::InProgress,
        }
    }

    /// The status this is, as an item holds it.
    #[must_use]
    pub const fn backlog_status(self) -> BacklogStatus {
        match self {
            Self::Backlog => BacklogStatus::Backlog,
            Self::InProgress => BacklogStatus::InProgress,
        }
    }
}

/// What a blocked item carries: why, a note, and where an unblock takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Why it is blocked.
    pub reason: BlockReason,
    /// The event, the decision, the old task.
    pub note: Option<String>,
    /// The status an unblock returns it to.
    pub before: ReturnTo,
}

/// Where an item stands; only `Blocked` carries a [`Block`], so a reason without a block cannot be written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BacklogStatus {
    /// Wanted, not started.
    #[default]
    Backlog,
    /// Spun up.
    InProgress,
    /// Waiting on what its block names.
    Blocked(Block),
    /// Finished.
    Done,
    /// Not wanted any more.
    Cancelled,
}

impl BacklogStatus {
    /// The status without its block.
    #[must_use]
    pub const fn kind(&self) -> ItemStatus {
        match self {
            Self::Backlog => ItemStatus::Backlog,
            Self::InProgress => ItemStatus::InProgress,
            Self::Blocked(_) => ItemStatus::Blocked,
            Self::Done => ItemStatus::Done,
            Self::Cancelled => ItemStatus::Cancelled,
        }
    }

    /// The block, when blocked.
    #[must_use]
    pub const fn block(&self) -> Option<&Block> {
        match self {
            Self::Blocked(block) => Some(block),
            Self::Backlog | Self::InProgress | Self::Done | Self::Cancelled => None,
        }
    }

    /// Whether the item is still to finish.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.kind().is_open()
    }

    /// Whether it is blocked as paused or behind a paused dependency ([`BlockReason::is_pause`]).
    #[must_use]
    pub const fn is_paused(&self) -> bool {
        match self {
            Self::Blocked(block) => block.reason.is_pause(),
            Self::Backlog | Self::InProgress | Self::Done | Self::Cancelled => false,
        }
    }

    /// The status a row holds: `status`, then `blocked_reason`, `blocked_note` and `status_before_block`, which only a
    /// blocked row has.
    ///
    /// # Errors
    ///
    /// Returns the [`UnknownWord`] of a word that does not parse, or of a blocked row that lacks its reason or the status
    /// to return to.
    pub fn from_columns(
        status: &str,
        reason: Option<&str>,
        note: Option<String>,
        before: Option<&str>,
    ) -> Result<Self, UnknownWord> {
        Ok(match status.parse::<ItemStatus>()? {
            ItemStatus::Backlog => Self::Backlog,
            ItemStatus::InProgress => Self::InProgress,
            ItemStatus::Done => Self::Done,
            ItemStatus::Cancelled => Self::Cancelled,
            ItemStatus::Blocked => {
                let missing = |kind| UnknownWord {
                    kind,
                    word: String::new(),
                    expected: &[],
                };
                Self::Blocked(Block {
                    reason: reason.ok_or_else(|| missing("block reason"))?.parse()?,
                    note,
                    before: before
                        .ok_or_else(|| missing("status before block"))?
                        .parse()?,
                })
            }
        })
    }
}

impl fmt::Display for BacklogStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked(block) => match &block.note {
                Some(note) => write!(f, "blocked ({}: {note})", block.reason),
                None => write!(f, "blocked ({})", block.reason),
            },
            Self::Backlog | Self::InProgress | Self::Done | Self::Cancelled => {
                f.write_str(self.kind().as_str())
            }
        }
    }
}

impl Serialize for BacklogStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let block = self.block();
        let mut out = serializer.serialize_struct("BacklogStatus", 4)?;
        out.serialize_field("status", &self.kind())?;
        out.serialize_field("blocked_reason", &block.map(|block| block.reason))?;
        out.serialize_field(
            "blocked_note",
            &block.and_then(|block| block.note.as_deref()),
        )?;
        out.serialize_field("status_before_block", &block.map(|block| block.before))?;
        out.end()
    }
}

impl BacklogActor {
    /// Who moves an item for an event's actor: the user as themselves (and the console, on their words), a worker as an explorer when
    /// it acts as the exploration adding its picks (`explorer`) and else as a worker, the tick and hooks as headwork.
    #[must_use]
    pub const fn from_actor(actor: crate::Actor, explorer: bool) -> Self {
        match actor {
            crate::Actor::User | crate::Actor::Console | crate::Actor::Desk => Self::User,
            crate::Actor::Worker if explorer => Self::Explorer,
            crate::Actor::Worker => Self::Worker,
            crate::Actor::Tick | crate::Actor::Hook => Self::Headwork,
        }
    }
}

text_enum!(
    /// Who moves an item (`docs/backlog.md`, section 10).
    BacklogActor, "backlog actor" {
        /// The user at the CLI, with no `HEADWORK_SESSION`.
        User => "user",
        /// The explore task linked to an epic, for that epic's children only.
        Explorer => "explorer",
        /// The task linked to the item, for that item only.
        Worker => "worker",
        /// headwork itself: hooks, close, tick, queue, reacting to a fact it holds.
        Headwork => "headwork",
    }
);

/// Where a move takes an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// To the backlog: a new item, or a done or cancelled one reopened.
    Backlog,
    /// Spun up: started, relinked to a new task, or respawned after its task was lost.
    InProgress,
    /// Blocked for `reason`, with a note.
    Blocked {
        /// Why.
        reason: BlockReason,
        /// The event, the decision, the old task.
        note: Option<String>,
    },
    /// Back to the status it had before its block.
    Unblock,
    /// Finished.
    Done,
    /// Not wanted any more.
    Cancelled,
    /// The link to a task that is over ends and the status stays; headwork only, for a done or blocked item and an
    /// in-progress epic whose explorer ended.
    Unlink,
}

impl Target {
    /// The status word this target names; an unblock names none of its own.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::InProgress => "in_progress",
            Self::Blocked { .. } => "blocked",
            Self::Unblock => "unblocked",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Unlink => "unlinked",
        }
    }
}

fn waiting_text(open: usize, cancelled: usize) -> String {
    let part = |count: usize, word: &str| (count > 0).then(|| format!("{count} {word}"));
    let parts = [part(open, "open"), part(cancelled, "cancelled")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let noun = if open + cancelled == 1 {
        "dependency"
    } else {
        "dependencies"
    };
    format!("{} {noun}", parts.join(" and "))
}

/// What the guard knows about an item besides its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts the guard reads, one per condition of a transition table row"
)]
pub struct MoveFacts<'a> {
    /// The name of the live task linked to it (any state but closed, dropped and failed).
    pub live_task: Option<&'a str>,
    /// Whether the acting worker's own task is the one linked to it; for headwork at a task's end, whether the ending task
    /// is.
    pub linked_to_actor: bool,
    /// Whether it is a child of the acting explorer's epic.
    pub in_actor_epic: bool,
    /// Whether it is the acting explorer's epic itself.
    pub is_actor_epic: bool,
    /// How many of its children are open (backlog, in progress or blocked); 0 for an item that is not an epic.
    pub open_children: usize,
    /// Whether it is an epic.
    pub is_epic: bool,
    /// Whether a task can work on it: its project is one headwork runs, or a spawn names the project.
    pub has_project: bool,
    /// Whether the move names a task to link that is not the live task linked to it.
    pub links_another_task: bool,
    /// How many items it depends on that are neither done nor cancelled.
    pub open_dependencies: usize,
    /// How many items it depends on that are cancelled.
    pub cancelled_dependencies: usize,
    /// The note of a finish or the reason of a cancel the move came with.
    pub reason: Option<&'a str>,
    /// Why the move is made: a bare move, a spawn linking a task, an analyzer's spawn, an analysis ready for review.
    pub via: MoveVia,
    /// Whether it was ever analyzed (a move of kind [`MoveKind::Analysis`] is logged for it) or is an epic's child, whose
    /// epic's plan is its analysis (`docs/backlog.md`, section 15).
    pub analyzed: bool,
    /// Whether it is blocked by its analysis: the newest move into its block is of kind [`MoveKind::Analysis`]. Only such a
    /// block is parked with a later.
    pub analysis_block: bool,
    /// Whether the acting worker's own task made that analysis block: the newest move into the block names it. The block
    /// ends the link, so a move [`MoveVia::Grill`] reads this instead of [`MoveFacts::linked_to_actor`].
    pub made_analysis_block: bool,
    /// Whether it is a child of an epic in an analysis block that the acting worker's own task made: a Drop of that epic
    /// at the grill cancels it with a move [`MoveVia::Grill`] ([`drop_cancels_child`]).
    pub in_grilled_epic: bool,
    /// Whether the go is the default for the acting worker's own task on it: its newest recorded pick since its analyze
    /// move is not Park or Drop, and no park request was logged in that window. Only then does the analyzer start it from
    /// its own analysis block ([`MoveVia::Grill`], backlog #387).
    pub go_default: bool,
    /// How many of its children a live task works on; 0 for an item that is not an epic. A pause of the epic is refused
    /// while any does.
    pub live_children: usize,
    /// The block it had when it was paused, read from the pause's `backlog-moved` event: an unpause puts it back.
    pub before_pause: Option<(BlockReason, Option<&'a str>)>,
    /// What a planned go from the desk or a console adds ([`MoveVia::DeskPlan`]); `None` for every other move.
    pub desk_plan: Option<DeskPlanFacts<'a>>,
}

/// The facts a planned go from the console tier adds to [`MoveFacts`] (`docs/decisions/2026-12-16-planned-items-start-at-once.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts the guard reads, one per refusal of the planned go"
)]
pub struct DeskPlanFacts<'a> {
    /// Whether the move comes from a console or desk session.
    pub console_tier: bool,
    /// Whether the session's newest `prompt` event is a typed one: neither a message from another session nor a
    /// notification.
    pub typed_turn: bool,
    /// The task kind the plan names.
    pub kind: &'a str,
    /// Whether `[dispatch] start_now_kinds` lists the kind.
    pub kind_listed: bool,
    /// Whether the item's project has the kind in its `main_only`.
    pub kind_main_only: bool,
    /// Whether the item is a child of an epic.
    pub is_child: bool,
    /// Whether an agent owns the item (a `For you` item has no task).
    pub agent_owned: bool,
}

/// Whether a Drop of its epic at the grill cancels a child in `status`, `live` when a live task is linked to it.
///
/// Every open child (in the backlog, in progress or blocked) that no live task works on. An open child a live task works
/// on stays open; a done or cancelled one stays as it is.
#[must_use]
pub const fn drop_cancels_child(status: &BacklogStatus, live: bool) -> bool {
    status.is_open() && !live
}

/// Why a move is made (`docs/backlog.md`, section 15): the guard tells a bare start from a spawn and an analysis by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveVia {
    /// A move on its own, by the CLI or a tool.
    #[default]
    Plain,
    /// A task is spawned and linked in the same operation: `spawn --backlog`, the epic runner, a respawn, a start from the
    /// stored plan.
    Spawn,
    /// The user's "Start now" of an item never analyzed (`docs/backlog.md`, section 15): a task is spawned from the item's
    /// own text and the flags the user set, linked in the same operation. It is the user's go in place of an analysis.
    StartNow,
    /// An analyzer (an `explore` task, `backlog analyze`) is spawned and linked.
    Analyze,
    /// The analysis is ready for the user's review: the analyzer ended, or (F2) the analyzer says so.
    Analysis,
    /// A merged pull request names the item as `backlog #N` and no task works on it: headwork finishes it
    /// (`docs/backlog.md`, section 10).
    NamedByPr,
    /// `backlog refine --apply` blocks an item in the backlog for a decision or an event because its own text says it
    /// waits (`docs/backlog.md`, section 20).
    Refine,
    /// The analyzer carries out the user's recorded Go, Park or Drop of its grill right after its own analysis block
    /// (`analysis_finish`, `docs/backlog.md`, section 15, "The grill"): an unblock (the start), a later or a cancel.
    Grill,
    /// The user planned the item in a conversation with the desk or a console: the plan stands in for the analysis and the go
    /// is set with it (`docs/decisions/2026-12-16-planned-items-start-at-once.md`). The item stays in the backlog.
    DeskPlan,
}

/// The reason of the `backlog-moved` event of a [`MoveVia::DeskPlan`] move.
pub const DESK_PLAN_REASON: &str = "planned with the user at the desk";

/// What kind of move the guard allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveKind {
    /// A new item.
    Add,
    /// Backlog to in progress.
    Start,
    /// In progress again, for a new task, after the old one ended.
    Relink,
    /// Blocked (task lost, partial) back to in progress.
    Respawn,
    /// Finished, and the link ended.
    Finish,
    /// Finished by headwork while its task still lives (it merged): the link stays, so the task can take it back if it
    /// opens another pull request ([`MoveKind::Unfinish`]).
    MergeFinish,
    /// Blocked.
    Block,
    /// Back from blocked.
    Unblock,
    /// Cancelled.
    Cancel,
    /// Done or cancelled back to the backlog.
    Reopen,
    /// Done back to in progress: its task, merged, opened another pull request.
    Unfinish,
    /// The link to a task that is over ends; the status stays, and a done item's note becomes the move's.
    Unlink,
    /// To in progress, linked to its analyzer (`backlog analyze`), from the backlog or a block for a decision, a lost task or
    /// a partial one (a re-analysis).
    Analyze,
    /// In progress to blocked for a decision: the analysis is ready for the user's review.
    Analysis,
    /// Blocked for a decision back to the backlog: the user parks it for later.
    Later,
}

impl MoveKind {
    /// Whether a move of this kind ends the user's go on the item (`docs/backlog.md`, section 17), so the store clears its
    /// `go_at` with the move.
    ///
    /// A finish or a cancel ends it (the work is over), a reopen or a later (back in the backlog for another day), and an
    /// analyze (a new analysis needs a new go). A start, a block and its respawn keep it, so a running item with the go still
    /// counts toward the item runner's limit and a failed start keeps its go for the Retry.
    #[must_use]
    pub const fn ends_go(self) -> bool {
        match self {
            Self::Finish
            | Self::MergeFinish
            | Self::Cancel
            | Self::Reopen
            | Self::Later
            | Self::Analyze => true,
            Self::Add
            | Self::Start
            | Self::Relink
            | Self::Respawn
            | Self::Block
            | Self::Unblock
            | Self::Unfinish
            | Self::Unlink
            | Self::Analysis => false,
        }
    }
}

/// What a move does to the item's link to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkEffect {
    /// The link stays as it is.
    Keep,
    /// The link ends.
    Clear,
    /// The item is linked to the task the move names, or to none when it names none.
    Set,
}

/// What a move does to the item's `done_on` and `done_note`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateEffect {
    /// They stay as they are.
    Keep,
    /// `done_on` becomes today and `done_note` the move's note or reason.
    Stamp,
    /// `done_on` stays and `done_note` becomes the move's note, when it has one.
    Renote,
    /// Both are cleared.
    Clear,
}

/// A move the guard allowed: the status before (none for a new item), the status after and the kind of move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemMove {
    /// The status before; `None` for a new item.
    pub from: Option<ItemStatus>,
    /// The status after, with its block.
    pub to: BacklogStatus,
    /// What kind of move it is.
    pub kind: MoveKind,
    /// What it does to the link.
    pub link: LinkEffect,
    /// What it does to the done date and note.
    pub dates: DateEffect,
}

/// Why the guard refused a move.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MoveRefusal {
    /// A worker touched an item its task is not linked to.
    #[error("a worker may change only the item its own task is linked to")]
    NotLinked,
    /// An explorer touched an item outside its epic.
    #[error("an explorer may change only its own epic's children")]
    OutsideEpic,
    /// An explorer finishing its epic while children are still open.
    #[error("the epic has {0} open children: finish or cancel them first")]
    ChildrenOpen(usize),
    /// Anyone but headwork finishing an item a live task works on.
    #[error("task {0} works on it: only headwork finishes it, when the task finishes")]
    FinishedByTask(String),
    /// A cancel of an item a live task works on, at the store; the ops-level cancel drops the task first.
    #[error("task {0} works on it: drop the task first, then cancel the item")]
    DropTaskFirst(String),
    /// A start, respawn, relink or unblock of an item that still waits for dependencies.
    #[error("it waits for {}: finish them, or remove the dependencies", waiting_text(*open, *cancelled))]
    Dependencies {
        /// Dependencies not yet done or cancelled.
        open: usize,
        /// Dependencies that were cancelled.
        cancelled: usize,
    },
    /// A pause of an epic while a live task works on one of its children.
    #[error("{0} of its children have a live task: finish or drop them first, then pause the epic")]
    ChildrenWork(usize),
    /// An unpause by anyone but the user.
    #[error("it is paused: only the user resumes it, with `backlog unblock`")]
    PausedByUser,
    /// A start or link while a live task already works on it.
    #[error("task {0} already works on it")]
    TaskWorks(String),
    /// A start of an item no task can work on.
    #[error("no task can work on it: its project is not one headwork runs")]
    NoProject,
    /// A note or reason that runs over several lines, which the file could not hold.
    #[error("the {0} must be one line")]
    MultiLine(&'static str),
    /// A block note holding `[` or `]`, which would break the status tag it is written into.
    #[error("the {0} must not hold `[` or `]`")]
    Bracket(&'static str),
    /// A done note whose parentheses do not pair up, which would break the `(done D: note)` group it is written into.
    #[error("the {0} must pair its parentheses")]
    Parentheses(&'static str),
    /// A cancel without a reason.
    #[error("an item is cancelled only with a reason (the user's words)")]
    ReasonRequired,
    /// A done item cancelled.
    #[error(
        "it is done: a done item is never cancelled; reopen it first (`backlog reopen`, `backlog_reopen`)"
    )]
    CancelDone,
    /// A move to the status it already has.
    #[error("it is already {0}{hint}", hint = after_already(*_0))]
    Already(ItemStatus),
    /// A block for a reason this actor may not give.
    #[error("the {actor} may not block an item for `{reason}`")]
    Reason {
        /// Who tried.
        actor: BacklogActor,
        /// The reason given.
        reason: BlockReason,
    },
    /// A bare start of an item that was never analyzed (`docs/backlog.md`, section 15).
    #[error(
        "it was never analyzed: run `backlog analyze` first (`backlog_analyze`), start it now (`backlog start --now`, \
         `backlog_start` with `now`), or spawn a task for it with `spawn --backlog`"
    )]
    NotAnalyzed,
    /// The analyzer starting its item from its analysis block after the user picked Park or Drop, or asked to park it.
    #[error("the user asked to park the item or picked Park or Drop: it is not started")]
    ParkRequested,
    /// A planned go while the session's newest prompt is not one the user typed.
    #[error(
        "the session's newest prompt is not one the user typed (a message from another session or a notification): a planned \
         go needs the user's own words"
    )]
    NotTyped,
    /// A planned go for an epic.
    #[error("it is an epic: its explorer splits it, so it is analyzed, never planned with a go")]
    PlannedEpic,
    /// A planned go for an epic's child.
    #[error("it belongs to an epic: the epic's runner starts it")]
    PlannedChild,
    /// A planned go for an item that is the user's own.
    #[error("it is for the user, not for an agent: there is no task to start")]
    PlannedForUser,
    /// A planned go for a main-only kind.
    #[error(
        "kind `{0}` is main only: it is analyzed first, so the analyzer plans its allowed commands"
    )]
    PlannedMainOnly(String),
    /// A planned go for a kind that is not started at once.
    #[error("kind `{0}` is not in `[dispatch] start_now_kinds`: it is analyzed first")]
    PlannedKindNotListed(String),
    /// A planned go for an item that was analyzed already.
    #[error("it was analyzed: its own plan stands")]
    PlannedAnalyzed,
    /// A move the table has no row for, for this actor.
    #[error("the {actor} may not move an item from {from} to {to}{}", first_step(*.actor, from))]
    NotAllowed {
        /// Who tried.
        actor: BacklogActor,
        /// The status before, or `new`.
        from: String,
        /// The target's word.
        to: &'static str,
    },
}

/// What to do about an item that already has the status a move asked for.
const fn after_already(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Blocked => ": unblock it first (`backlog unblock`, `backlog_unblock`)",
        ItemStatus::Backlog | ItemStatus::InProgress | ItemStatus::Done | ItemStatus::Cancelled => {
            ""
        }
    }
}

/// The move that has to come before a refused one, for the user, who may make it.
fn first_step(actor: BacklogActor, from: &str) -> &'static str {
    if actor != BacklogActor::User {
        return "";
    }
    match from {
        "done" | "cancelled" => ": reopen it first (`backlog reopen`, `backlog_reopen`)",
        "blocked" => ": unblock it first (`backlog unblock`, `backlog_unblock`)",
        _ => "",
    }
}

fn not_allowed(actor: BacklogActor, from: Option<ItemStatus>, to: &Target) -> MoveRefusal {
    MoveRefusal::NotAllowed {
        actor,
        from: from.map_or_else(|| "new".to_owned(), |status| status.as_str().to_owned()),
        to: to.word(),
    }
}

const fn moved(from: Option<ItemStatus>, to: BacklogStatus, kind: MoveKind) -> ItemMove {
    ItemMove {
        from,
        to,
        kind,
        link: LinkEffect::Keep,
        dates: DateEffect::Keep,
    }
}

/// The link and date effects of an allowed move: a start, relink or respawn links the move's task; a finish stamps the
/// date and ends the link, except headwork's finish of an item whose task still lives (merged), which keeps it so the
/// task can take it back; a cancel stamps and ends the link; a reopen clears the date and ends the link (a done item
/// may still be linked to its merged task); an unfinish clears the date; a block for a lost
/// task ends the link; an analyze links the analyzer; an analysis block and a later end the link, so an analyzer's later end
/// never moves the item again; everything else keeps both.
fn with_effects(step: ItemMove) -> ItemMove {
    let (link, dates) = match (step.kind, &step.to) {
        (MoveKind::Start | MoveKind::Relink | MoveKind::Respawn | MoveKind::Analyze, _) => {
            (LinkEffect::Set, DateEffect::Keep)
        }
        (MoveKind::MergeFinish, _) => (LinkEffect::Keep, DateEffect::Stamp),
        (MoveKind::Finish | MoveKind::Cancel, _) => (LinkEffect::Clear, DateEffect::Stamp),
        (MoveKind::Unlink, BacklogStatus::Done) => (LinkEffect::Clear, DateEffect::Renote),
        (MoveKind::Unlink | MoveKind::Analysis | MoveKind::Later, _) => {
            (LinkEffect::Clear, DateEffect::Keep)
        }
        (MoveKind::Reopen, _) => (LinkEffect::Clear, DateEffect::Clear),
        (MoveKind::Unfinish, _) => (LinkEffect::Keep, DateEffect::Clear),
        (MoveKind::Block, BacklogStatus::Blocked(block))
            if block.reason == BlockReason::TaskLost =>
        {
            (LinkEffect::Clear, DateEffect::Keep)
        }
        (MoveKind::Add | MoveKind::Block | MoveKind::Unblock, _) => {
            (LinkEffect::Keep, DateEffect::Keep)
        }
    };
    ItemMove {
        link,
        dates,
        ..step
    }
}

fn one_line(field: &'static str, text: Option<&str>) -> Result<(), MoveRefusal> {
    let Some(text) = text else {
        return Ok(());
    };
    if text.contains(['\n', '\r']) {
        Err(MoveRefusal::MultiLine(field))
    } else {
        Ok(())
    }
}

/// Refuses a text whose parentheses do not pair up: a `)` with no `(` before it, or a `(` left open.
fn balanced(field: &'static str, text: Option<&str>) -> Result<(), MoveRefusal> {
    let mut depth = 0_usize;
    for c in text.unwrap_or_default().chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or(MoveRefusal::Parentheses(field))?;
            }
            _ => {}
        }
    }
    if depth == 0 {
        Ok(())
    } else {
        Err(MoveRefusal::Parentheses(field))
    }
}

/// The guard every move of an item passes (`docs/backlog.md`, section 10, "Transitions and who may make each").
///
/// `from` is the item's status, `None` for an item not yet added. A worker may only block its own in-progress item for a
/// decision or an event and unblock it; an explorer may add items and touch only its epic's children; only headwork
/// finishes an item a live task works on; a cancel of such an item is refused until its task is dropped; a done item is
/// never cancelled.
///
/// # Errors
///
/// Returns the [`MoveRefusal`] that names why the move is not allowed.
pub fn transition(
    from: Option<&BacklogStatus>,
    to: &Target,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    if let Target::Blocked { note, .. } = to {
        one_line("note", note.as_deref())?;
        if note
            .as_deref()
            .is_some_and(|note| note.contains(['[', ']']))
        {
            return Err(MoveRefusal::Bracket("note"));
        }
    }
    one_line("reason", facts.reason)?;
    if matches!(to, Target::Done | Target::Unlink) {
        balanced("note", facts.reason)?;
    }
    decide(from, to, actor, facts).map(with_effects)
}

fn decide(
    from: Option<&BacklogStatus>,
    to: &Target,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    use BacklogActor as A;
    let kind = from.map(BacklogStatus::kind);
    let refuse = || not_allowed(actor, kind, to);
    if actor == A::Worker && !facts.linked_to_actor && facts.via != MoveVia::Grill {
        return Err(MoveRefusal::NotLinked);
    }
    if facts.via == MoveVia::DeskPlan {
        return desk_plan(from, to, actor, facts);
    }
    let Some(from) = from else {
        return match (to, actor) {
            (Target::Backlog, A::User | A::Explorer | A::Headwork) => {
                Ok(moved(None, BacklogStatus::Backlog, MoveKind::Add))
            }
            (
                Target::Blocked {
                    reason: BlockReason::Depends,
                    note,
                },
                A::Explorer,
            ) if facts.in_actor_epic => Ok(moved(
                None,
                BacklogStatus::Blocked(Block {
                    reason: BlockReason::Depends,
                    note: note.clone(),
                    before: ReturnTo::Backlog,
                }),
                MoveKind::Add,
            )),
            (_, A::Explorer) => Err(MoveRefusal::OutsideEpic),
            _ => Err(refuse()),
        };
    };
    if actor == A::Explorer && facts.is_actor_epic {
        return finish_epic(from, to, facts);
    }
    if actor == A::Explorer && !facts.in_actor_epic {
        return Err(MoveRefusal::OutsideEpic);
    }
    let kind = Some(from.kind());
    if facts.via == MoveVia::Grill {
        return grill(from, to, actor, facts);
    }
    match to {
        Target::Backlog => to_backlog(from, actor, facts),
        Target::InProgress if facts.via == MoveVia::Analyze => analyze(from, actor, facts)
            .map(|()| moved(kind, BacklogStatus::InProgress, MoveKind::Analyze)),
        Target::InProgress => {
            start(from, actor, facts).map(|kind_of| moved(kind, BacklogStatus::InProgress, kind_of))
        }
        Target::Blocked {
            reason: BlockReason::Paused,
            note,
        } => pause(from, note.as_ref(), actor, facts),
        Target::Blocked { reason, note } if facts.via == MoveVia::Analysis => {
            analysis(from, *reason, note.as_ref(), actor, facts)
        }
        Target::Blocked { reason, note } if facts.via == MoveVia::Refine => {
            refine_block(from, *reason, note.as_ref(), actor)
        }
        Target::Blocked { reason, note } => block(from, *reason, note.as_ref(), actor, facts),
        Target::Unblock => unblock(from, actor, facts),
        Target::Done if facts.via == MoveVia::NamedByPr => named_finish(from, actor, facts)
            .map(|()| moved(kind, BacklogStatus::Done, MoveKind::Finish)),
        Target::Done => {
            finish(from, actor, facts).map(|kind_of| moved(kind, BacklogStatus::Done, kind_of))
        }
        Target::Unlink => {
            unlink(from, actor, facts).map(|()| moved(kind, from.clone(), MoveKind::Unlink))
        }
        Target::Cancelled => cancel(from, actor, facts)
            .map(|()| moved(kind, BacklogStatus::Cancelled, MoveKind::Cancel)),
    }
}

/// The user's plan made with the desk or a console ([`MoveVia::DeskPlan`]): an item in the backlog stays there, logged as
/// analyzed, and the go is set with it.
///
/// Only the user's own words count: the move comes from a console or desk session whose newest prompt is a typed one
/// ([`DeskPlanFacts::typed_turn`]). It takes a plain top-level item of an agent, never analyzed, whose planned kind is in
/// `[dispatch] start_now_kinds` and is not main only in its project.
fn desk_plan(
    from: Option<&BacklogStatus>,
    to: &Target,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    let refuse = || not_allowed(actor, from.map(BacklogStatus::kind), to);
    let (Some(plan), Some(BacklogStatus::Backlog), Target::Backlog, BacklogActor::User) =
        (facts.desk_plan, from, to, actor)
    else {
        return Err(refuse());
    };
    if !plan.console_tier {
        return Err(refuse());
    }
    if !plan.typed_turn {
        return Err(MoveRefusal::NotTyped);
    }
    if facts.is_epic {
        return Err(MoveRefusal::PlannedEpic);
    }
    if plan.is_child {
        return Err(MoveRefusal::PlannedChild);
    }
    if !plan.agent_owned {
        return Err(MoveRefusal::PlannedForUser);
    }
    if plan.kind_main_only {
        return Err(MoveRefusal::PlannedMainOnly(plan.kind.to_owned()));
    }
    if !plan.kind_listed {
        return Err(MoveRefusal::PlannedKindNotListed(plan.kind.to_owned()));
    }
    if facts.analyzed {
        return Err(MoveRefusal::PlannedAnalyzed);
    }
    if let Some(task) = facts.live_task {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    if !facts.has_project {
        return Err(MoveRefusal::NoProject);
    }
    Ok(moved(
        Some(ItemStatus::Backlog),
        BacklogStatus::Backlog,
        MoveKind::Analysis,
    ))
}

/// Back to the status before the block: a paused item only by the user ([`unpause`]), a dependency
/// block only once no dependency waits.
fn unblock(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    match from {
        BacklogStatus::Blocked(block) if block.reason == BlockReason::Paused => {
            unpause(block, actor, facts)
        }
        BacklogStatus::Blocked(block)
            if matches!(
                actor,
                BacklogActor::Headwork | BacklogActor::Worker | BacklogActor::User
            ) =>
        {
            if block.reason.is_dependency()
                && (facts.open_dependencies > 0 || facts.cancelled_dependencies > 0)
            {
                return Err(MoveRefusal::Dependencies {
                    open: facts.open_dependencies,
                    cancelled: facts.cancelled_dependencies,
                });
            }
            let back = if block.before == ReturnTo::InProgress
                && facts.live_task.is_none()
                && !facts.is_epic
                && !facts.analysis_block
                && matches!(block.reason, BlockReason::Decision | BlockReason::Event)
            {
                BacklogStatus::Backlog
            } else {
                block.before.backlog_status()
            };
            Ok(moved(Some(ItemStatus::Blocked), back, MoveKind::Unblock))
        }
        BacklogStatus::Blocked(_)
        | BacklogStatus::Backlog
        | BacklogStatus::InProgress
        | BacklogStatus::Done
        | BacklogStatus::Cancelled => Err(not_allowed(actor, Some(from.kind()), &Target::Unblock)),
    }
}

/// Back to the backlog: a done or cancelled item reopened, or an item blocked as `decision` or `event` with no live task
/// parked for later. A `task_lost`, `partial` or dependency block is refused.
fn to_backlog(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    use BacklogActor as A;
    let kind = Some(from.kind());
    let refuse = || not_allowed(actor, kind, &Target::Backlog);
    match from {
        BacklogStatus::Done | BacklogStatus::Cancelled if matches!(actor, A::User) => {
            Ok(moved(kind, BacklogStatus::Backlog, MoveKind::Reopen))
        }
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Decision | BlockReason::Event,
            ..
        }) if matches!(actor, A::User) && (!facts.is_epic || facts.analysis_block) => {
            facts.live_task.map_or_else(
                || Ok(moved(kind, BacklogStatus::Backlog, MoveKind::Later)),
                |task| Err(MoveRefusal::TaskWorks(task.to_owned())),
            )
        }
        BacklogStatus::Backlog => Err(MoveRefusal::Already(ItemStatus::Backlog)),
        BacklogStatus::Done
        | BacklogStatus::Cancelled
        | BacklogStatus::InProgress
        | BacklogStatus::Blocked(_) => Err(refuse()),
    }
}

/// The analyzer acts on the user's pick at its grill ([`MoveVia::Grill`]): from its own analysis block (a decision block
/// whose newest move in is of kind `analysis`, made by the acting worker's task: [`MoveFacts::made_analysis_block`], since
/// the block ended the link and the generic `NotLinked` check is skipped for these rows) with no live task, Go unblocks it
/// back to the status it had before (the start, unless the user parked it: [`MoveFacts::go_default`]), Park goes back to
/// the backlog as a later, Drop is a cancel with a reason and Done finishes an analysis whose accepted outcome is that
/// there is nothing to build ([`MoveFacts::analysis_block`]). A Drop of an epic first cancels, with a reason, each child
/// of it that [`drop_cancels_child`] takes ([`MoveFacts::in_grilled_epic`]). A worker that made neither block is
/// `NotLinked`; everything else is refused, and so is any other actor.
fn grill(
    from: &BacklogStatus,
    to: &Target,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    let refuse = || not_allowed(actor, Some(from.kind()), to);
    if actor != BacklogActor::Worker {
        return Err(refuse());
    }
    if facts.in_grilled_epic && *to == Target::Cancelled {
        return dropped_child(from, to, actor, facts);
    }
    if !facts.made_analysis_block {
        return Err(MoveRefusal::NotLinked);
    }
    let analysis_block = matches!(
        from,
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Decision,
            ..
        })
    ) && facts.analysis_block;
    if !analysis_block {
        return Err(refuse());
    }
    let (to, kind) = match (to, from) {
        (Target::Unblock | Target::Done, _) if !facts.go_default => {
            return Err(MoveRefusal::ParkRequested);
        }
        (Target::Unblock, BacklogStatus::Blocked(block)) => {
            (block.before.backlog_status(), MoveKind::Unblock)
        }
        (Target::Backlog, _) => (BacklogStatus::Backlog, MoveKind::Later),
        (Target::Cancelled, _) if facts.reason.is_none_or(|reason| reason.trim().is_empty()) => {
            return Err(MoveRefusal::ReasonRequired);
        }
        (Target::Cancelled, _) => (BacklogStatus::Cancelled, MoveKind::Cancel),
        (Target::Done, _) => (BacklogStatus::Done, MoveKind::Finish),
        (
            Target::Unblock,
            BacklogStatus::Backlog
            | BacklogStatus::InProgress
            | BacklogStatus::Done
            | BacklogStatus::Cancelled,
        )
        | (Target::InProgress | Target::Blocked { .. } | Target::Unlink, _) => {
            return Err(refuse());
        }
    };
    if let Some(task) = facts.live_task {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    Ok(moved(Some(from.kind()), to, kind))
}

/// A child of an epic dropped at the grill is cancelled with a reason when [`drop_cancels_child`] takes it: a live task
/// keeps it (`TaskWorks`), and a done or cancelled child is refused.
fn dropped_child(
    from: &BacklogStatus,
    to: &Target,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    if facts.reason.is_none_or(|reason| reason.trim().is_empty()) {
        return Err(MoveRefusal::ReasonRequired);
    }
    if let Some(task) = facts.live_task.filter(|_| from.is_open()) {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    if !drop_cancels_child(from, facts.live_task.is_some()) {
        return Err(not_allowed(actor, Some(from.kind()), to));
    }
    Ok(moved(
        Some(from.kind()),
        BacklogStatus::Cancelled,
        MoveKind::Cancel,
    ))
}

/// The one move an explorer makes on its epic itself: in progress to done once no child is open (`plan_finish`). The link
/// ends even though the live task is the explorer's own.
fn finish_epic(
    from: &BacklogStatus,
    to: &Target,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    match (from, to) {
        (BacklogStatus::InProgress, Target::Done) if facts.open_children > 0 => {
            Err(MoveRefusal::ChildrenOpen(facts.open_children))
        }
        (BacklogStatus::InProgress, Target::Done) => Ok(moved(
            Some(ItemStatus::InProgress),
            BacklogStatus::Done,
            MoveKind::Finish,
        )),
        _ => Err(not_allowed(BacklogActor::Explorer, Some(from.kind()), to)),
    }
}

/// An analyzer's spawn: the user moves an item in the backlog, or blocked for a decision, a lost task
/// or a partial one (a re-analysis), to in progress, linked to the analyzer, under a start's checks. headwork (the
/// analysis runner) moves only an item in the backlog that was never analyzed: a re-analysis stays the user's.
fn analyze(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<(), MoveRefusal> {
    let from_allowed = matches!(
        from,
        BacklogStatus::Backlog
            | BacklogStatus::Blocked(Block {
                reason: BlockReason::Decision | BlockReason::TaskLost | BlockReason::Partial,
                ..
            })
    );
    let actor_allowed = match actor {
        BacklogActor::User => true,
        BacklogActor::Headwork => matches!(from, BacklogStatus::Backlog) && !facts.analyzed,
        BacklogActor::Explorer | BacklogActor::Worker => false,
    };
    if !from_allowed || !actor_allowed {
        return Err(not_allowed(actor, Some(from.kind()), &Target::InProgress));
    }
    if let Some(task) = facts.live_task {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    if !facts.has_project {
        return Err(MoveRefusal::NoProject);
    }
    if facts.open_dependencies > 0 || facts.cancelled_dependencies > 0 {
        return Err(MoveRefusal::Dependencies {
            open: facts.open_dependencies,
            cancelled: facts.cancelled_dependencies,
        });
    }
    Ok(())
}

/// The analysis is ready for review: an in-progress item is blocked for a decision by headwork at its analyzer's end (the
/// ending task is the one linked to it) or by the analyzer itself, the worker linked to it.
fn analysis(
    from: &BacklogStatus,
    reason: BlockReason,
    note: Option<&String>,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    let by_analyzer =
        facts.linked_to_actor && matches!(actor, BacklogActor::Headwork | BacklogActor::Worker);
    if *from != BacklogStatus::InProgress || reason != BlockReason::Decision || !by_analyzer {
        return Err(not_allowed(
            actor,
            Some(from.kind()),
            &Target::Blocked { reason, note: None },
        ));
    }
    Ok(moved(
        Some(ItemStatus::InProgress),
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Decision,
            note: note.cloned(),
            before: ReturnTo::InProgress,
        }),
        MoveKind::Analysis,
    ))
}

/// An item in the backlog is blocked for a decision or an event because its own text says it waits ([`MoveVia::Refine`]),
/// headwork's only.
fn refine_block(
    from: &BacklogStatus,
    reason: BlockReason,
    note: Option<&String>,
    actor: BacklogActor,
) -> Result<ItemMove, MoveRefusal> {
    if actor != BacklogActor::Headwork
        || *from != BacklogStatus::Backlog
        || !matches!(reason, BlockReason::Decision | BlockReason::Event)
    {
        return Err(not_allowed(
            actor,
            Some(from.kind()),
            &Target::Blocked { reason, note: None },
        ));
    }
    Ok(moved(
        Some(ItemStatus::Backlog),
        BacklogStatus::Blocked(Block {
            reason,
            note: note.cloned(),
            before: ReturnTo::Backlog,
        }),
        MoveKind::Block,
    ))
}

fn block(
    from: &BacklogStatus,
    reason: BlockReason,
    note: Option<&String>,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    let before = match from {
        BacklogStatus::Backlog => ReturnTo::Backlog,
        BacklogStatus::InProgress => ReturnTo::InProgress,
        BacklogStatus::Blocked(Block {
            reason: current,
            before,
            ..
        }) if actor == BacklogActor::Headwork
            && current.is_dependency()
            && reason.is_dependency() =>
        {
            *before
        }
        BacklogStatus::Blocked(Block {
            reason: current,
            before,
            ..
        }) if actor == BacklogActor::User
            && current.is_given_by_hand()
            && reason.is_given_by_hand()
            && !facts.analysis_block =>
        {
            *before
        }
        BacklogStatus::Blocked(_) => return Err(MoveRefusal::Already(ItemStatus::Blocked)),
        BacklogStatus::Done | BacklogStatus::Cancelled => {
            return Err(not_allowed(
                actor,
                Some(from.kind()),
                &Target::Blocked { reason, note: None },
            ));
        }
    };
    if !matches!(from, BacklogStatus::Blocked(_)) {
        block_allowed(before, reason, actor, facts.is_epic)?;
    }
    Ok(moved(
        Some(from.kind()),
        BacklogStatus::Blocked(Block {
            reason,
            note: note.cloned(),
            before,
        }),
        MoveKind::Block,
    ))
}

/// A pause (`docs/backlog.md`, section 10, "Paused"): the user blocks an open item as `paused`, from the
/// backlog, from in progress or from any other block, keeping the status an unblock returns it to; the block it leaves is
/// kept on the pause's event and put back by the unpause ([`MoveFacts::before_pause`]). Refused while a live task works on
/// it, while a live task works on one of an epic's children, and for an item already paused.
fn pause(
    from: &BacklogStatus,
    note: Option<&String>,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    if !matches!(actor, BacklogActor::User) {
        return Err(MoveRefusal::Reason {
            actor,
            reason: BlockReason::Paused,
        });
    }
    let before = match from {
        BacklogStatus::Backlog => ReturnTo::Backlog,
        BacklogStatus::InProgress => ReturnTo::InProgress,
        BacklogStatus::Blocked(block) if block.reason == BlockReason::Paused => {
            return Err(MoveRefusal::Already(ItemStatus::Blocked));
        }
        BacklogStatus::Blocked(block) => block.before,
        BacklogStatus::Done | BacklogStatus::Cancelled => {
            return Err(not_allowed(
                actor,
                Some(from.kind()),
                &Target::Blocked {
                    reason: BlockReason::Paused,
                    note: None,
                },
            ));
        }
    };
    if let Some(task) = facts.live_task {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    if facts.live_children > 0 {
        return Err(MoveRefusal::ChildrenWork(facts.live_children));
    }
    Ok(moved(
        Some(from.kind()),
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Paused,
            note: note.cloned(),
            before,
        }),
        MoveKind::Block,
    ))
}

/// An unpause: only the user lift a `paused` block, back to the block the item had when it was
/// paused ([`MoveFacts::before_pause`]) or else to the status before the block. Dependencies are settled after it.
fn unpause(
    block: &Block,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<ItemMove, MoveRefusal> {
    if !matches!(actor, BacklogActor::User) {
        return Err(MoveRefusal::PausedByUser);
    }
    let to = match facts.before_pause {
        Some((reason, note)) if reason != BlockReason::Paused => BacklogStatus::Blocked(Block {
            reason,
            note: note.map(str::to_owned),
            before: block.before,
        }),
        Some(_) | None => block.before.backlog_status(),
    };
    Ok(moved(Some(ItemStatus::Blocked), to, MoveKind::Unblock))
}

/// Headwork ends the link of a done or blocked item whose task is over, and of an in-progress epic whose explorer, the
/// task linked to it, ended (merged, while that task still lives, or closed); the status stays.
fn unlink(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<(), MoveRefusal> {
    match from {
        BacklogStatus::Done | BacklogStatus::Blocked(_)
            if actor == BacklogActor::Headwork && facts.live_task.is_none() =>
        {
            Ok(())
        }
        BacklogStatus::InProgress
            if actor == BacklogActor::Headwork && facts.is_epic && facts.linked_to_actor =>
        {
            Ok(())
        }
        BacklogStatus::Done
        | BacklogStatus::Blocked(_)
        | BacklogStatus::Backlog
        | BacklogStatus::InProgress
        | BacklogStatus::Cancelled => Err(not_allowed(actor, Some(from.kind()), &Target::Unlink)),
    }
}

fn start(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<MoveKind, MoveRefusal> {
    use BacklogActor as A;
    let refuse = || not_allowed(actor, Some(from.kind()), &Target::InProgress);
    if *from == BacklogStatus::Done && actor == A::Headwork {
        let Some(task) = facts.live_task else {
            return Err(refuse());
        };
        if facts.links_another_task {
            return Err(MoveRefusal::TaskWorks(task.to_owned()));
        }
        if !facts.has_project {
            return Err(MoveRefusal::NoProject);
        }
        return Ok(MoveKind::Unfinish);
    }
    let kind = match from {
        BacklogStatus::Backlog
            if matches!(actor, A::User) && facts.via == MoveVia::Plain && !facts.analyzed =>
        {
            return Err(MoveRefusal::NotAnalyzed);
        }
        BacklogStatus::Backlog if matches!(actor, A::User | A::Headwork) => MoveKind::Start,
        BacklogStatus::InProgress if matches!(actor, A::User | A::Headwork) => MoveKind::Relink,
        BacklogStatus::Blocked(Block {
            reason: BlockReason::TaskLost | BlockReason::Partial,
            ..
        }) if matches!(actor, A::User | A::Headwork) => MoveKind::Respawn,
        BacklogStatus::Backlog
        | BacklogStatus::InProgress
        | BacklogStatus::Blocked(_)
        | BacklogStatus::Done
        | BacklogStatus::Cancelled => return Err(refuse()),
    };
    if let Some(task) = facts.live_task {
        return Err(MoveRefusal::TaskWorks(task.to_owned()));
    }
    if !facts.has_project {
        return Err(MoveRefusal::NoProject);
    }
    if matches!(kind, MoveKind::Start | MoveKind::Respawn | MoveKind::Relink)
        && (facts.open_dependencies > 0 || facts.cancelled_dependencies > 0)
    {
        return Err(MoveRefusal::Dependencies {
            open: facts.open_dependencies,
            cancelled: facts.cancelled_dependencies,
        });
    }
    Ok(kind)
}

/// Who may block an item for which reason, by the status it is blocked from. headwork blocks an in-progress item for a
/// lost or partial task, and an in-progress epic, and only an epic, for `decision` (the epic runner's churn cap,
/// `docs/backlog.md`, section 13); it blocks an item in the backlog for `depends` and `dep_cancelled` only.
fn block_allowed(
    before: ReturnTo,
    reason: BlockReason,
    actor: BacklogActor,
    is_epic: bool,
) -> Result<(), MoveRefusal> {
    use BacklogActor as A;
    use BlockReason as R;
    let allowed = match (before, actor) {
        (ReturnTo::InProgress, A::Worker | A::User) | (ReturnTo::Backlog, A::User) => {
            matches!(reason, R::Decision | R::Event)
        }
        (ReturnTo::InProgress, A::Headwork) => {
            matches!(reason, R::TaskLost | R::Partial) || (is_epic && reason == R::Decision)
        }
        (ReturnTo::Backlog, A::Headwork) => {
            matches!(reason, R::Depends | R::DepCancelled | R::DepPaused)
        }
        (ReturnTo::Backlog, A::Explorer) => matches!(reason, R::Depends),
        (ReturnTo::InProgress, A::Explorer) | (ReturnTo::Backlog, A::Worker) => {
            return Err(MoveRefusal::NotAllowed {
                actor,
                from: before.status().as_str().to_owned(),
                to: "blocked",
            });
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(MoveRefusal::Reason { actor, reason })
    }
}

/// Headwork finishes an open item a merged pull request names, only while no live task is linked to it; an epic is
/// finished by its explorer, never by a name in a pull request.
fn named_finish(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<(), MoveRefusal> {
    match from {
        BacklogStatus::Done => Err(MoveRefusal::Already(ItemStatus::Done)),
        BacklogStatus::Backlog | BacklogStatus::InProgress | BacklogStatus::Blocked(_)
            if actor == BacklogActor::Headwork && !facts.is_epic =>
        {
            facts
                .live_task
                .map_or(Ok(()), |task| Err(MoveRefusal::TaskWorks(task.to_owned())))
        }
        BacklogStatus::Backlog
        | BacklogStatus::InProgress
        | BacklogStatus::Blocked(_)
        | BacklogStatus::Cancelled => Err(not_allowed(actor, Some(from.kind()), &Target::Done)),
    }
}

fn finish(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<MoveKind, MoveRefusal> {
    use BacklogActor as A;
    match (from, actor) {
        (BacklogStatus::Done, _) => Err(MoveRefusal::Already(ItemStatus::Done)),
        (BacklogStatus::InProgress, A::Headwork) if facts.live_task.is_some() => {
            Ok(MoveKind::MergeFinish)
        }
        (BacklogStatus::InProgress, A::Headwork) => Ok(MoveKind::Finish),
        (
            BacklogStatus::Backlog | BacklogStatus::InProgress | BacklogStatus::Blocked(_),
            A::User,
        ) => facts.live_task.map_or(Ok(MoveKind::Finish), |task| {
            Err(MoveRefusal::FinishedByTask(task.to_owned()))
        }),
        _ => Err(not_allowed(actor, Some(from.kind()), &Target::Done)),
    }
}

fn cancel(
    from: &BacklogStatus,
    actor: BacklogActor,
    facts: &MoveFacts<'_>,
) -> Result<(), MoveRefusal> {
    use BacklogActor as A;
    match (from, actor) {
        (BacklogStatus::Done, _) => Err(MoveRefusal::CancelDone),
        (BacklogStatus::Cancelled, _) => Err(MoveRefusal::Already(ItemStatus::Cancelled)),
        (
            BacklogStatus::Backlog | BacklogStatus::InProgress | BacklogStatus::Blocked(_),
            A::User,
        )
        | (BacklogStatus::Backlog | BacklogStatus::Blocked(_), A::Explorer) => {
            if let Some(task) = facts.live_task {
                return Err(MoveRefusal::DropTaskFirst(task.to_owned()));
            }
            Ok(())
        }
        _ => Err(not_allowed(actor, Some(from.kind()), &Target::Cancelled)),
    }
}

/// What the task said about its item when it ended: the outcome of the worker's `done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskOutcome {
    /// The task finished the work.
    #[default]
    Done,
    /// The task closed without finishing the work: the item is blocked as `partial`.
    Partial,
}

impl TaskOutcome {
    /// The word a `done` call gives for it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Partial => "partial",
        }
    }
}

impl crate::Words for TaskOutcome {
    const WORDS: &'static [&'static str] = &["done", "partial"];
}

impl FromStr for TaskOutcome {
    type Err = UnknownWord;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        match word {
            "done" => Ok(Self::Done),
            "partial" => Ok(Self::Partial),
            other => Err(UnknownWord {
                kind: "task outcome",
                word: other.to_owned(),
                expected: <Self as crate::Words>::WORDS,
            }),
        }
    }
}

/// What the end of a task does to each in-progress item linked to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskEndEffect {
    /// The item is done today with this note, and the link ends.
    Finish {
        /// `task <name> merged <urls>`, or `task <name>, no pull request`.
        note: String,
    },
    /// The item is blocked (`task_lost`) with this note, back to in progress on unblock, and the link ends.
    Lost {
        /// `task <name> dropped` or `task <name> failed`.
        note: String,
    },
    /// The item is blocked (`partial`) with this note: the task closed without finishing it.
    Partial {
        /// `task <name> partial`, then the worker's note.
        note: String,
    },
    /// An epic whose explorer merged or closed: it stays in progress and the link ends, so a later explorer can take it.
    Release {
        /// `task <name> ended, the epic stays in progress`.
        note: String,
    },
    /// The item's analyzer merged or closed: the item is blocked for a decision with this note, the analysis ready for the
    /// user's review, and the link ends.
    Analyzed {
        /// `analysis ready: task <name> ended`.
        note: String,
    },
}

impl TaskEndEffect {
    /// The move this effect asks of the guard.
    #[must_use]
    pub fn target(&self) -> Target {
        match self {
            Self::Finish { .. } => Target::Done,
            Self::Lost { note } => Target::Blocked {
                reason: BlockReason::TaskLost,
                note: Some(note.clone()),
            },
            Self::Partial { note } => Target::Blocked {
                reason: BlockReason::Partial,
                note: Some(note.clone()),
            },
            Self::Release { .. } => Target::Unlink,
            Self::Analyzed { note } => Target::Blocked {
                reason: BlockReason::Decision,
                note: Some(note.clone()),
            },
        }
    }

    /// Why the move this effect asks for is made: an analysis for [`TaskEndEffect::Analyzed`], a plain move otherwise.
    #[must_use]
    pub const fn via(&self) -> MoveVia {
        match self {
            Self::Analyzed { .. } => MoveVia::Analysis,
            Self::Finish { .. }
            | Self::Lost { .. }
            | Self::Partial { .. }
            | Self::Release { .. } => MoveVia::Plain,
        }
    }
}

/// Who ended a task that reached `closed`: the task itself, or the user's force-close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedBy {
    /// The task closed itself: a worker's `done`, or the close that follows a merge.
    Checked,
    /// The user closed it by hand (`force-close`).
    Forced {
        /// The worker's newest report was `done`, or it stored a report output on the item.
        done_reported: bool,
    },
}

/// What a task that moves to `state` does to each in-progress item linked to it (`docs/backlog.md`, section 10).
///
/// `merged` finishes it; `closed` (an item still in progress, so it never saw `merged`) finishes it, naming the merged
/// pull requests or saying there was none; `dropped` and `failed` block it as `task_lost`, unless the task already merged
/// work (an item a merged task took back when it opened another pull request), which finishes it; any other state leaves
/// it alone. `merged_urls` are the task's merged pull requests, oldest first.
///
/// A `closed` task the user force-closed (`ended_by`) with no merged pull request and no done report blocks the item as
/// `task_lost` instead of finishing it.
///
/// An epic (`kind`) is never finished by its explorer's end, only by `plan_finish` or the user: merged or closed, whatever
/// the outcome, it is released (in progress, link ended); dropped or failed, it is blocked as `task_lost`.
#[must_use]
pub fn on_task_end(
    state: TaskState,
    outcome: TaskOutcome,
    kind: ItemKind,
    merged_urls: &[String],
    task_name: &str,
    ended_by: EndedBy,
) -> Option<TaskEndEffect> {
    if kind == ItemKind::Epic {
        return epic_task_end(state, task_name);
    }
    let merged = || {
        if merged_urls.is_empty() {
            format!("task {task_name} merged")
        } else {
            format!("task {task_name} merged {}", merged_urls.join(", "))
        }
    };
    match (state, outcome) {
        (TaskState::Merged | TaskState::Closed, TaskOutcome::Partial) => {
            Some(TaskEndEffect::Partial {
                note: format!("task {task_name} partial"),
            })
        }
        (TaskState::Merged, TaskOutcome::Done) => Some(TaskEndEffect::Finish { note: merged() }),
        (TaskState::Closed, TaskOutcome::Done)
            if merged_urls.is_empty()
                && ended_by
                    == (EndedBy::Forced {
                        done_reported: false,
                    }) =>
        {
            Some(TaskEndEffect::Lost {
                note: format!("task {task_name} closed, no pull request"),
            })
        }
        (TaskState::Closed, TaskOutcome::Done) => Some(TaskEndEffect::Finish {
            note: if merged_urls.is_empty() {
                format!("task {task_name}, no pull request")
            } else {
                merged()
            },
        }),
        (TaskState::Dropped | TaskState::Failed, _) if !merged_urls.is_empty() => {
            Some(TaskEndEffect::Finish { note: merged() })
        }
        (TaskState::Dropped, _) => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} dropped"),
        }),
        (TaskState::Failed, _) => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} failed"),
        }),
        (
            TaskState::Queued
            | TaskState::Spawning
            | TaskState::Working
            | TaskState::NeedsUser
            | TaskState::InReview
            | TaskState::Closing
            | TaskState::Interrupted
            | TaskState::Parking
            | TaskState::Parked,
            _,
        ) => None,
    }
}

/// What the end of an item's analyzer (`backlog analyze`, `docs/backlog.md`, section 15) does to its in-progress item.
///
/// Plain item or epic alike: merged or closed, whatever the outcome, the item is blocked for the user's
/// review of the analysis ([`TaskEndEffect::Analyzed`], never finished or released, so no epic reaches the runner before
/// the user's start); dropped or failed, it is blocked as `task_lost`.
#[must_use]
pub fn on_analyzer_end(state: TaskState, task_name: &str) -> Option<TaskEndEffect> {
    match state {
        TaskState::Merged | TaskState::Closed => Some(TaskEndEffect::Analyzed {
            note: format!("analysis ready: task {task_name} ended"),
        }),
        TaskState::Dropped => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} dropped"),
        }),
        TaskState::Failed => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} failed"),
        }),
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Closing
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => None,
    }
}

fn epic_task_end(state: TaskState, task_name: &str) -> Option<TaskEndEffect> {
    match state {
        TaskState::Merged | TaskState::Closed => Some(TaskEndEffect::Release {
            note: format!("task {task_name} ended, the epic stays in progress"),
        }),
        TaskState::Dropped => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} dropped"),
        }),
        TaskState::Failed => Some(TaskEndEffect::Lost {
            note: format!("task {task_name} failed"),
        }),
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Closing
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => None,
    }
}

/// What a task's state does to an item linked to it that is not in progress (`docs/backlog.md`, section 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedEnd {
    /// A done item goes back to in progress: its task, merged, opened another pull request.
    Unfinish,
    /// The link ends and the status stays; a done item's note becomes this one, naming every merged pull request.
    Unlink {
        /// The new done note, for a done item.
        note: Option<String>,
    },
}

/// What a task that moves to `state` does to a linked item of status `status` other than in progress.
///
/// Back in review, a done item (finished when the task merged) is in progress again; closed, dropped or failed, a done
/// item loses its link and its note names every merged pull request, and a blocked one loses its link and keeps its block.
#[must_use]
pub fn on_linked_end(
    state: TaskState,
    status: ItemStatus,
    merged_urls: &[String],
    task_name: &str,
) -> Option<LinkedEnd> {
    let over = matches!(
        state,
        TaskState::Closed | TaskState::Dropped | TaskState::Failed
    );
    match status {
        ItemStatus::Done if state == TaskState::InReview => Some(LinkedEnd::Unfinish),
        ItemStatus::Done if over => Some(LinkedEnd::Unlink {
            note: Some(if merged_urls.is_empty() {
                format!("task {task_name}, no pull request")
            } else {
                format!("task {task_name} merged {}", merged_urls.join(", "))
            }),
        }),
        ItemStatus::Blocked if over => Some(LinkedEnd::Unlink { note: None }),
        ItemStatus::Backlog
        | ItemStatus::InProgress
        | ItemStatus::Blocked
        | ItemStatus::Done
        | ItemStatus::Cancelled => None,
    }
}
