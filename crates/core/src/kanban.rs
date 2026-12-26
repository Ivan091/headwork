//! The kanban board (`headwork board`): backlog items and the tasks that work on them in,
//! columns and lanes out.
//!
//! Columns are the committed stages an item passes (`docs/internals.md`): Analyze (the items under their
//! analyzer and the head of the analysis runner's queue), To Do (open items with the user's go, and the planned
//! children of an epic that is started or has a go), In progress (queued, working, and a pull request open or merged
//! and closing), Needs you (blocked on the user: a decision, an analysis ready among them, a lost task, partial work, a
//! cancelled dependency), On hold (waiting on an event or a dependency, parked or task-less) and Paused (put off by the
//! user, or behind a paused dependency) and Standing (the open items a standing session, a task with `keep`, works on). An idea
//! with no go that is not at the head of the analysis queue is no card:
//! the Backlog tab lists it. Done and cancelled items are no cards: they leave the board for the History tab and, for
//! two days, the Finished strip ([`Kanban::recent`]). [`stage_of`] puts a card in its column; an ask of the user is a
//! badge ([`needs_you`]), not a stage. [`build`] is pure: facts in, board out.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use serde::Serialize;

use crate::TaskState;
use crate::TaskStatus;
use crate::backlog::{
    AWAITING_INSTALL, BacklogDate, BacklogItem, BacklogStatus, Block, BlockReason, DepAction,
    DepFacts, DepParent, DepWork, ItemKind, ItemStatus, ReturnTo, UnreadResult, dep_action,
};
use crate::wip::{ColumnKey, Wip};
use crate::{ChecksState, Mergeable};

/// The facts about items the board cannot read from the items alone (`docs/internals.md`): which are under
/// analysis, and which wait in Review because an analysis finished.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    /// The items whose linked task is their analyzer and that are in progress: the Analyze column's `analyzing` cards.
    pub analyzing: BTreeSet<i64>,
    /// The head of the analysis runner's queue: the first `[dispatch] max_analyzers` (at least 1) ideas of the runner's
    /// candidates, the Analyze column's `next` cards. The caller reads them from the store, so this module stays pure.
    pub analysis_queue: BTreeSet<i64>,
    /// The blocked items whose newest block is an analysis: the Needs you column's "analysis ready" cards.
    pub analysis_ready: BTreeSet<i64>,
    /// The items whose analysis was logged: the `analyzed` mark.
    pub analyzed: BTreeSet<i64>,
    /// The tasks an item blocked `task_lost` lost: its card says so, so they are left out of [`Kanban::unlinked`].
    pub lost_tasks: BTreeSet<i64>,
    /// When each paused item (or one behind a paused dependency) entered that block: the newest pause or `dep_paused`
    /// move's time, as the event log holds it.
    pub paused_since: BTreeMap<i64, String>,
}

/// What a Paused card shows beside the item's note: since when, how many items wait on it, and the paused dependency it
/// waits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PauseCard {
    /// When it entered the block, from [`Marks::paused_since`].
    pub since: Option<String>,
    /// How many open items depend on it.
    pub dependents: usize,
    /// For an item blocked `dep_paused`, the first of its dependencies that is paused.
    pub waits_on: Option<i64>,
}

/// The review open on a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CardReview {
    /// The level: 1 light, 2 standard, 3 strict.
    pub level: u8,
    /// The round, from 1.
    pub round: u8,
    /// The review's state word.
    pub state: String,
    /// Findings waiting on the implementing lead.
    pub findings: u32,
}

/// The checks and the conflicts of one open pull request, for a card's badge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrBadge {
    /// The pull request URL.
    pub url: String,
    /// How its checks stood when the tick last asked.
    pub checks: ChecksState,
    /// Whether it merged cleanly when the tick last asked.
    pub mergeable: Mergeable,
}

/// What a card shows of a top-level task, its parts rolled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskCard {
    /// The task's id.
    pub id: i64,
    /// `<project>-<slug>`.
    pub name: String,
    /// The project the task belongs to.
    pub project: String,
    /// The lifecycle state.
    pub state: TaskState,
    /// The rolled-up status.
    pub status: TaskStatus,
    /// The model.
    pub model: String,
    /// The effort, `?` when none is stored.
    pub effort: String,
    /// The level of the review planned for it.
    pub review_plan: Option<u8>,
    /// The review open on it.
    pub review: Option<CardReview>,
    /// The open pull requests of the task and its parts.
    pub prs: Vec<String>,
    /// What the tick stored about each of them: checks and conflicts.
    pub pr_badges: Vec<PrBadge>,
    /// How many parts it has.
    pub parts: u32,
    /// The parts that wait on the user.
    pub asking_parts: Vec<String>,
    /// The tokens it and its parts spent.
    pub tokens: u64,
    /// Their estimate at list prices, when prices are configured.
    pub estimate: Option<String>,
    /// How many tick findings stand on it.
    pub findings: u32,
    /// The gate class a waiter of it waits a slot of.
    pub waiting_for: Option<String>,
    /// Whether it closes without asking the user.
    pub silent: bool,
    /// The dependency that is gone, for a queued task.
    pub dead_dependency: Option<String>,
    /// When it last changed.
    pub updated_at: String,
    /// Whether its session only waits on the user (a dialog ask, or the idle mark): the In progress limit does not count it.
    pub waits: bool,
    /// Whether it is a standing session.
    pub keep: bool,
}

/// Whether a task is a standing session that still lives: one with `keep` that is neither closed nor dropped.
#[must_use]
pub const fn is_standing(keep: bool, state: TaskState) -> bool {
    keep && !matches!(state, TaskState::Closed | TaskState::Dropped)
}

/// How [`build`] cuts the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Only this project.
    pub project: Option<String>,
    /// How many days the Finished strip looks back, counting today as the first; the caller reads the strip from the store.
    pub recent_days: u32,
    /// The ids at the head of the analysis runner's queue: the Analyze column's `next` cards (the caller reads them from the
    /// store and the config).
    pub analysis_queue: BTreeSet<i64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            project: None,
            recent_days: 2,
            analysis_queue: BTreeSet::new(),
        }
    }
}

/// An item that finished lately, for the Finished strip under the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finished {
    /// The item, done or cancelled.
    pub item: BacklogItem,
    /// The day it finished, `YYYY-MM-DD`.
    pub finished: String,
}

/// One dependency of a card: the item it waits on and where that item stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DepLabel {
    /// The item's id.
    pub id: i64,
    /// Its status; an item that is gone is left out.
    pub status: ItemStatus,
    /// Its title, or its text when it has none.
    pub title: String,
    /// Where it stands in a few words (`idea`, `analyzed`, `working`).
    pub label: String,
    /// What starts it, when something does.
    pub action: Option<DepAction>,
    /// Why "start all" leaves it out.
    pub skip: Option<String>,
}

impl DepLabel {
    /// The label of `dep` as a dependency of a card.
    #[must_use]
    pub fn of(dep: &BacklogItem, facts: &DepFacts) -> Self {
        let state = dep_action(facts);
        Self {
            id: dep.id,
            status: dep.draft.status.kind(),
            title: if dep.title.is_empty() {
                dep.draft.text.clone()
            } else {
                dep.title.clone()
            },
            label: state.label,
            action: state.action,
            skip: state.skip,
        }
    }
}

/// What [`dep_action`] reads of `dep`: its status, its marks, its linked task's state, its epic and its `not_before`.
#[must_use]
pub fn dep_facts(
    dep: &BacklogItem,
    all: &[BacklogItem],
    marks: &Marks,
    today: &BacklogDate,
) -> DepFacts {
    let epics: BTreeMap<i64, &BacklogItem> = all
        .iter()
        .filter(|item| item.kind == ItemKind::Epic)
        .map(|item| (item.id, item))
        .collect();
    let started = started_epics(&epics, marks);
    DepFacts {
        status: dep.draft.status.kind(),
        reason: dep.draft.status.block().map(|block| block.reason),
        owner: dep.draft.owner,
        analyzed: marks.analyzed.contains(&dep.id),
        analysis_ready: marks.analysis_ready.contains(&dep.id),
        work: (dep.draft.status.kind() == ItemStatus::InProgress).then(|| {
            if marks.analyzing.contains(&dep.id) {
                DepWork::Analyzing
            } else {
                dep.task
                    .as_ref()
                    .map_or(DepWork::NoTask, |task| DepWork::of(task.state))
            }
        }),
        parent: dep
            .parent
            .filter(|parent| epics.contains_key(parent))
            .map(|id| DepParent {
                id,
                started: started.contains(&id),
            }),
        held_until: dep
            .draft
            .not_before
            .as_ref()
            .filter(|date| *date > today)
            .map(ToString::to_string),
        awaiting_install: false,
    }
}

/// One item on the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the page reads each flag by name; none is a state of another"
)]
pub struct Card {
    /// The item, as the board's JSON serialises it.
    pub item: BacklogItem,
    /// The lane it sits in when the board groups by epic.
    pub lane: String,
    /// The project lane it sits in when the board does not group by epic.
    pub project_lane: String,
    /// Whether it waits on the user (the digest's rule).
    pub waiting: bool,
    /// Whether a future `not_before` holds it back.
    pub held: bool,
    /// Whether an in progress item has no live task.
    pub drift: bool,
    /// Whether its linked task analyzes it (an Analyze card chipped `analyzing`).
    pub analyzer: bool,
    /// Whether it stands at the head of the analysis runner's queue (an Analyze card chipped `next`).
    pub analysis_next: bool,
    /// Whether a finished analysis blocks it (a Review card told from the other decision blocks).
    pub analysis_ready: bool,
    /// Whether an analysis of it was logged (the Backlog column's `analyzed` mark).
    pub analyzed: bool,
    /// Whether it is a child of a started epic or an epic with a go that has not begun (a To Do card).
    pub planned: bool,
    /// What its stage adds: the sub-stage of an In progress card and what a queued one waits for, why an On hold card
    /// holds, the PR state of a card.
    pub stage_label: Option<String>,
    /// The task working on it, when it is on the board.
    pub task: Option<TaskCard>,
    /// The items it waits on, `after #12, #14`, each with its status.
    pub deps: Vec<DepLabel>,
    /// For a paused card in the On hold column, what it shows of the pause.
    pub pause: Option<PauseCard>,
}

/// How many children of an epic stand in one status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StatusCount {
    /// The status.
    pub status: ItemStatus,
    /// The children in it.
    pub count: usize,
}

/// The header of an epic's lane: the epic and what its children add up to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EpicHead {
    /// The epic item.
    pub item: BacklogItem,
    /// Its children by status, the statuses that hold none left out.
    pub counts: Vec<StatusCount>,
    /// The tokens its children's tasks spent.
    pub tokens: u64,
}

/// How many colours epics take turns in; the page's palette has this many.
pub const EPIC_COLORS: usize = 12;

/// An epic's colour and name, for the chips of its children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EpicTag {
    /// The epic's item id.
    pub id: i64,
    /// Its text.
    pub name: String,
    /// Its colour, below [`EPIC_COLORS`]: the epic's rank by id among every epic, round the palette.
    pub color: usize,
    /// Whether the epic is done: the page hides its lane and its legend chip unless it shows done epics.
    pub done: bool,
}

/// One column of the board, told by `stage_of`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Column {
    /// The column key: one of [`COLUMN_KEYS`].
    pub key: &'static str,
    /// The item status.
    pub status: ItemStatus,
    /// How many items it holds, shown or not.
    pub count: usize,
    /// The cards, those that need the user first.
    pub cards: Vec<Card>,
    /// The cards Needs you counts beside its own: in In progress those whose session only waits on the user, which In
    /// progress does not count against its limit; in Standing those that need the user ([`needs_you`]), since an idle
    /// standing session is normal.
    pub waiting: usize,
    /// What the column's limit is checked against: its cards without the waiting ones, plus (Needs you) those; `build` leaves it
    /// the card count, [`Kanban::set_limits`] fills it.
    pub counted: usize,
    /// The WIP limit of the column; `build` leaves it `None`, the caller fills it from the store ([`Kanban::set_limits`]).
    pub limit: Option<u32>,
    /// Whether the column holds more than its limit.
    pub over: bool,
}

/// A swimlane: a project, or an epic holding its children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lane {
    /// `project:<name>`, or `epic:<id>`.
    pub key: String,
    /// What the lane is called.
    pub title: String,
    /// For an epic's lane, its header.
    pub epic: Option<EpicHead>,
}

/// The whole board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kanban {
    /// The store's date.
    pub today: String,
    /// The seven columns, in order ([`COLUMN_KEYS`]).
    pub columns: Vec<Column>,
    /// The items finished in the last days, newest first, filled by the caller from the store; [`build`] leaves it empty.
    pub recent: Vec<Finished>,
    /// How many items finished in those days, shown or not.
    pub recent_total: usize,
    /// Why the caller could not read the Finished strip, shown in place of it.
    pub recent_error: Option<String>,
    /// The lanes that hold a card, by name.
    pub lanes: Vec<Lane>,
    /// Every epic with its colour.
    pub epics: Vec<EpicTag>,
    /// The open items that wait on the user, by the digest's rule.
    pub waiting: Vec<i64>,
    /// Top-level tasks no item links (started before every task got one).
    pub unlinked: Vec<TaskCard>,
    /// The done items whose result waits unread, filled by the caller from the store; [`build`] leaves it empty.
    pub unread: Vec<UnreadEntry>,
}

impl Kanban {
    /// The cards each column holds beside `limits`.
    #[must_use]
    ///
    /// In progress counts the cards that do not only wait on the user; Needs you counts its own cards plus those waiting ones
    /// and the Standing cards that need the user ([`Wip`]). [`Wip::waiting`] is the In progress ones alone.
    pub fn wip(&self, limits: impl IntoIterator<Item = (ColumnKey, NonZeroU32)>) -> Wip {
        let waiting: usize = self.columns.iter().map(|column| column.waiting).sum();
        let in_progress_waiting: usize = self
            .columns
            .iter()
            .filter(|column| column.key == ColumnKey::InProgress.key())
            .map(|column| column.waiting)
            .sum();
        Wip::new(
            self.columns.iter().filter_map(|column| {
                column.key.parse::<ColumnKey>().ok().map(|key| {
                    let count = match key {
                        ColumnKey::InProgress => column.count.saturating_sub(column.waiting),
                        ColumnKey::NeedsYou => column.count + waiting,
                        ColumnKey::Analyze
                        | ColumnKey::Todo
                        | ColumnKey::OnHold
                        | ColumnKey::Paused
                        | ColumnKey::Standing => column.count,
                    };
                    (key, count)
                })
            }),
            limits,
        )
        .with_waiting(in_progress_waiting)
    }

    /// Marks each column with its limit and whether it is over, from `wip`.
    pub fn set_limits(&mut self, wip: &Wip) {
        for column in &mut self.columns {
            if let Ok(key) = column.key.parse::<ColumnKey>() {
                column.limit = wip.limit(key).map(NonZeroU32::get);
                column.over = wip.over(key);
                column.counted = wip.count(key);
            }
        }
    }
}

/// One unread result on the board: the item's newest unread result with the item's title and project, so the Unread results
/// strip lists items older than the Finished window without another fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadEntry {
    /// The item.
    pub item: i64,
    /// The kind word of its newest unread result.
    pub kind: String,
    /// When that result was stored.
    pub created_at: String,
    /// The item's title.
    pub title: String,
    /// The item's project.
    pub project: String,
}

impl UnreadEntry {
    /// The unread `result` of `item`.
    #[must_use]
    pub fn of(result: UnreadResult, item: &BacklogItem) -> Self {
        Self {
            item: result.item,
            kind: result.kind,
            created_at: result.created_at,
            title: item.title.clone(),
            project: item.draft.project.clone(),
        }
    }
}

/// The column keys in the order the board shows them (`docs/decisions/2026-12-05-board-five-columns.md`).
pub const COLUMN_KEYS: [&str; 7] = [
    "analyze",
    "todo",
    "in_progress",
    "needs_you",
    "on_hold",
    "paused",
    "standing",
];

/// The task status that places a card, with an open ask of the task or a part ignored: asking is a badge, not a stage.
#[must_use]
pub fn stage_status(task: &TaskCard) -> TaskStatus {
    if task.status != TaskStatus::NeedsYou {
        return task.status;
    }
    let open_pr = !task.prs.is_empty();
    match task.state {
        TaskState::Queued => TaskStatus::Queued,
        TaskState::InReview => TaskStatus::InReview,
        TaskState::Merged | TaskState::Closing if task.parts == 0 => TaskStatus::Finished,
        _ if open_pr && task.parts == 0 => TaskStatus::InReview,
        TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::Merged
        | TaskState::Closing
        | TaskState::Closed
        | TaskState::Dropped
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parking
        | TaskState::Parked => TaskStatus::Working,
    }
}

/// Whether the task or one of its parts waits on the user: the red badge on a card.
#[must_use]
pub fn needs_you(card: &Card) -> bool {
    card.waiting
        || card
            .task
            .as_ref()
            .is_some_and(|task| task.status == TaskStatus::NeedsYou)
}

/// The column a card stands in.
///
/// `backlog` (no column: the Backlog tab lists them) holds the open items with no go yet; Analyze the items under their
/// analyzer and the head of the analysis runner's queue; To Do the items with a go and the planned children of an epic
/// that is started or has a go; In progress the queued tasks, the tasks at work and those whose pull request is open or
/// merged and closing; Needs you the blocked items that wait on the user ([`BlockReason::waits_on_user`]); On hold the
/// items blocked on an event or a dependency and the parked, interrupted and task-less items in progress; Paused the
/// paused items and those behind a paused dependency. A task that asks the user stays in the column of its real stage,
/// with its badge. An open item whose task is a standing session ([`is_standing`]) is in Standing, whatever else holds.
#[must_use]
pub fn stage_of(card: &Card) -> &'static str {
    let standing = card
        .task
        .as_ref()
        .is_some_and(|task| is_standing(task.keep, task.state));
    if standing && card.item.draft.status.kind().is_open() {
        return "standing";
    }
    match &card.item.draft.status {
        BacklogStatus::Blocked(block) if block.reason.is_pause() => "paused",
        BacklogStatus::Backlog if card.analysis_next => "analyze",
        BacklogStatus::InProgress if card.analyzer => "analyze",
        BacklogStatus::Backlog | BacklogStatus::Blocked(_) if card.planned => "todo",
        BacklogStatus::Backlog if card.item.go_at.is_some() => "todo",
        BacklogStatus::Backlog => "backlog",
        BacklogStatus::Blocked(block) if waits_as_idea(&card.item, block) => "backlog",
        BacklogStatus::InProgress => in_progress_stage(card),
        BacklogStatus::Blocked(block) if block.reason.waits_on_user() => "needs_you",
        BacklogStatus::Blocked(_) | BacklogStatus::Done | BacklogStatus::Cancelled => "on_hold",
    }
}

fn in_progress_stage(card: &Card) -> &'static str {
    card.task
        .as_ref()
        .filter(|_| !card.drift)
        .map_or("on_hold", task_stage)
}

/// The column key a task stands in by itself.
///
/// In progress while queued, at work, or with a pull request open or merged and closing; On hold when parked,
/// interrupted, failed or dropped; Standing for a live standing session.
#[must_use]
pub fn task_stage(task: &TaskCard) -> &'static str {
    if is_standing(task.keep, task.state) {
        return "standing";
    }
    match stage_status(task) {
        TaskStatus::Queued
        | TaskStatus::Working
        | TaskStatus::NeedsYou
        | TaskStatus::InReview
        | TaskStatus::Finished => "in_progress",
        TaskStatus::Parked | TaskStatus::Interrupted | TaskStatus::Failed | TaskStatus::Dropped => {
            "on_hold"
        }
    }
}

/// The column key an item stands in from its status and go alone, without its task or its epic: `None` for an
/// item that is over or in progress (its column depends on the task).
#[must_use]
pub const fn item_stage(item: &BacklogItem) -> Option<&'static str> {
    match &item.draft.status {
        BacklogStatus::Backlog if item.go_at.is_some() => Some("todo"),
        BacklogStatus::Backlog => Some("backlog"),
        BacklogStatus::Blocked(block) if waits_as_idea(item, block) => Some("backlog"),
        BacklogStatus::Blocked(block) if block.reason.is_pause() => Some("paused"),
        BacklogStatus::Blocked(block) if block.reason.waits_on_user() => Some("needs_you"),
        BacklogStatus::Blocked(_) => Some("on_hold"),
        BacklogStatus::InProgress | BacklogStatus::Done | BacklogStatus::Cancelled => None,
    }
}

/// Whether a blocked item is still an idea: it waits only on a dependency, returns to the backlog, and it has no go.
/// The Backlog tab lists it, not the board.
#[must_use]
pub const fn waits_as_idea(item: &BacklogItem, block: &Block) -> bool {
    matches!(block.reason, BlockReason::Depends)
        && matches!(block.before, ReturnTo::Backlog)
        && item.go_at.is_none()
}

/// The name a column goes by on screen.
#[must_use]
pub fn stage_name(key: &str) -> &'static str {
    match key {
        "backlog" => "Backlog",
        "analyze" => "Analyze",
        "todo" => "To Do",
        "in_progress" => "In progress",
        "needs_you" => "Needs you",
        "paused" => "Paused",
        "standing" => "Standing",
        _ => "On hold",
    }
}

fn queued_label(task: &TaskCard) -> String {
    match (&task.dead_dependency, &task.waiting_for) {
        (Some(gone), _) => format!("queued, waits for dependency {gone}"),
        (None, Some(gate)) => format!("queued, waits for slot {gate}"),
        (None, None) => "queued".to_owned(),
    }
}

fn stage_label(card: &Card, stage: &str) -> Option<String> {
    let task = card.task.as_ref();
    match stage {
        "todo" if card.planned => {
            let open: Vec<String> = card
                .deps
                .iter()
                .filter_map(|dep| {
                    if dep.status.is_open() {
                        Some(format!("#{}", dep.id))
                    } else if dep.label == AWAITING_INSTALL {
                        Some(format!("#{} ({AWAITING_INSTALL})", dep.id))
                    } else {
                        None
                    }
                })
                .collect();
            Some(if open.is_empty() {
                "planned".to_owned()
            } else {
                format!("waits for {}", open.join(", "))
            })
        }
        "todo" => Some("go".to_owned()),
        "analyze" => Some(if card.analyzer { "analyzing" } else { "next" }.to_owned()),
        "in_progress" => task.map(|task| match stage_status(task) {
            TaskStatus::Queued => queued_label(task),
            TaskStatus::Finished => "merged, closing".to_owned(),
            TaskStatus::InReview => "PR open".to_owned(),
            TaskStatus::Working
            | TaskStatus::NeedsYou
            | TaskStatus::Parked
            | TaskStatus::Interrupted
            | TaskStatus::Failed
            | TaskStatus::Dropped => "working".to_owned(),
        }),
        "standing" => task.map(|task| match stage_status(task) {
            TaskStatus::Queued => queued_label(task),
            TaskStatus::InReview => "PR open".to_owned(),
            TaskStatus::Working
            | TaskStatus::NeedsYou
            | TaskStatus::Finished
            | TaskStatus::Parked
            | TaskStatus::Interrupted
            | TaskStatus::Failed
            | TaskStatus::Dropped => task.state.as_str().to_owned(),
        }),
        "paused" => Some(
            card.pause
                .as_ref()
                .and_then(|pause| pause.waits_on)
                .map_or_else(
                    || "paused".to_owned(),
                    |dep| format!("waits on paused #{dep}"),
                ),
        ),
        "on_hold" => match &card.item.draft.status {
            BacklogStatus::InProgress => Some(
                match task.filter(|_| !card.drift).map(|task| task.status) {
                    Some(TaskStatus::Parked | TaskStatus::Interrupted) => "parked",
                    _ => "no task",
                }
                .to_owned(),
            ),
            BacklogStatus::Backlog
            | BacklogStatus::Blocked(_)
            | BacklogStatus::Done
            | BacklogStatus::Cancelled => None,
        },
        _ => None,
    }
}

/// Where a card stands inside its column, the furthest sub-stage first: in In progress merged and closing, then PR open,
/// then working, then queued, then analyzing; in To Do the planned children, then the items with a go; in On hold the
/// stalled tasks, then the blocked items.
fn sub_stage(card: &Card, stage: &str) -> u8 {
    let task = card.task.as_ref().map(stage_status);
    match stage {
        "analyze" if card.analyzer => 0,
        "in_progress" => match task {
            Some(TaskStatus::Finished) => 0,
            Some(TaskStatus::InReview) => 1,
            Some(TaskStatus::Queued) => 3,
            Some(
                TaskStatus::Working
                | TaskStatus::NeedsYou
                | TaskStatus::Parked
                | TaskStatus::Interrupted
                | TaskStatus::Failed
                | TaskStatus::Dropped,
            )
            | None => 2,
        },
        "todo" if card.planned => 0,
        "analyze" | "todo" => 1,
        "on_hold" => match &card.item.draft.status {
            BacklogStatus::Blocked(_) => 1,
            BacklogStatus::Backlog
            | BacklogStatus::InProgress
            | BacklogStatus::Done
            | BacklogStatus::Cancelled => 0,
        },
        _ => 0,
    }
}

const fn column_status(key: &str) -> ItemStatus {
    match key.as_bytes() {
        b"analyze" | b"todo" => ItemStatus::Backlog,
        b"in_progress" | b"standing" => ItemStatus::InProgress,
        _ => ItemStatus::Blocked,
    }
}

/// The lane key of a project.
#[must_use]
pub fn lane_key(project: &str) -> String {
    format!("project:{project}")
}

/// The lane key of an epic.
#[must_use]
pub fn epic_lane_key(id: i64) -> String {
    format!("epic:{id}")
}

/// Builds the board from every item, the top-level tasks on the board, the ids waiting on the user and the tokens
/// each task spent (`spend`, by task id).
///
/// An epic is a lane, not a card: its children sit in its lane, in the column of their own status.
#[must_use]
pub fn build(
    items: &[BacklogItem],
    tasks: &[TaskCard],
    waiting: &[i64],
    spend: &BTreeMap<i64, u64>,
    today: &BacklogDate,
    marks: &Marks,
    options: &Options,
) -> Kanban {
    let by_id: BTreeMap<i64, &TaskCard> = tasks.iter().map(|task| (task.id, task)).collect();
    let linked: BTreeSet<i64> = items
        .iter()
        .filter_map(|item| item.task.as_ref().map(|task| task.id))
        .collect();
    let epics: BTreeMap<i64, &BacklogItem> = items
        .iter()
        .filter(|item| item.kind == ItemKind::Epic)
        .map(|item| (item.id, item))
        .collect();
    let epic_of = |item: &BacklogItem| item.parent.filter(|parent| epics.contains_key(parent));
    let started = started_epics(&epics, marks);
    let project_ok = |project: &str| {
        options
            .project
            .as_ref()
            .is_none_or(|wanted| wanted == project)
    };
    let shown = |item: &BacklogItem| {
        project_ok(&item.draft.project)
            || epic_of(item)
                .and_then(|parent| epics.get(&parent))
                .is_some_and(|epic| project_ok(&epic.draft.project))
    };
    let cards: Vec<Card> = items
        .iter()
        .filter(|item| is_card(item, marks) && shown(item))
        .map(|item| {
            card(
                item,
                &by_id,
                waiting,
                today,
                items,
                epic_of(item),
                marks,
                &started,
            )
        })
        .filter(|card| stage_of(card) != "backlog")
        .collect();
    let mut lanes: BTreeMap<(String, i64), Lane> = BTreeMap::new();
    for card in &cards {
        let project = card.item.draft.project.clone();
        lanes.entry((project.clone(), 0)).or_insert_with(|| Lane {
            key: lane_key(&project),
            title: project,
            epic: None,
        });
    }
    for epic in epics.values() {
        let children: Vec<&BacklogItem> = items
            .iter()
            .filter(|item| item.parent == Some(epic.id) && item.kind == ItemKind::Item)
            .collect();
        if !project_ok(&epic.draft.project) && !children.iter().any(|child| shown(child)) {
            continue;
        }
        lanes.insert(
            (epic.draft.project.clone(), epic.id),
            epic_lane(epic, &children, spend),
        );
    }
    let lanes: Vec<Lane> = lanes.into_values().collect();
    let tags = epic_tags(&epics);
    let columns = COLUMN_KEYS
        .into_iter()
        .map(|key| column(key, &cards))
        .collect();
    let unlinked = tasks
        .iter()
        .filter(|task| !linked.contains(&task.id) && !marks.lost_tasks.contains(&task.id))
        .filter(|task| {
            options
                .project
                .as_ref()
                .is_none_or(|project| *project == task.project)
        })
        .cloned()
        .collect();
    Kanban {
        today: today.to_string(),
        columns,
        recent: Vec::new(),
        recent_total: 0,
        recent_error: None,
        lanes,
        epics: tags,
        waiting: waiting.to_vec(),
        unlinked,
        unread: Vec::new(),
    }
}

/// The epics whose children are committed work: started (in progress, not under analysis) or given a go in the backlog.
fn started_epics(epics: &BTreeMap<i64, &BacklogItem>, marks: &Marks) -> BTreeSet<i64> {
    epics
        .values()
        .filter(|epic| match epic.draft.status.kind() {
            ItemStatus::InProgress => !marks.analyzing.contains(&epic.id),
            ItemStatus::Backlog => epic.go_at.is_some(),
            ItemStatus::Blocked | ItemStatus::Done | ItemStatus::Cancelled => false,
        })
        .map(|epic| epic.id)
        .collect()
}

fn is_card(item: &BacklogItem, marks: &Marks) -> bool {
    item.draft.status.kind().is_open()
        && (item.kind == ItemKind::Item
            || match item.draft.status.kind() {
                ItemStatus::InProgress => marks.analyzing.contains(&item.id),
                ItemStatus::Blocked => true,
                ItemStatus::Backlog => marks.analysis_queue.contains(&item.id),
                ItemStatus::Done | ItemStatus::Cancelled => false,
            })
}

fn epic_lane(epic: &BacklogItem, children: &[&BacklogItem], spend: &BTreeMap<i64, u64>) -> Lane {
    Lane {
        key: epic_lane_key(epic.id),
        title: format!("#{} {}", epic.id, epic.draft.text),
        epic: Some(EpicHead {
            item: epic.clone(),
            counts: counts(children),
            tokens: children
                .iter()
                .filter_map(|child| child.task.as_ref().map(|task| task.id))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|task| spend.get(&task).copied().unwrap_or(0))
                .sum(),
        }),
    }
}

/// The colour and name of every epic among `items`, by the rank rule the board uses; the board's JSON sends the same list.
#[must_use]
pub fn epic_tags_of(items: &[BacklogItem]) -> Vec<EpicTag> {
    let epics: BTreeMap<i64, &BacklogItem> = items
        .iter()
        .filter(|item| item.kind == ItemKind::Epic)
        .map(|item| (item.id, item))
        .collect();
    epic_tags(&epics)
}

fn epic_tags(epics: &BTreeMap<i64, &BacklogItem>) -> Vec<EpicTag> {
    epics
        .values()
        .enumerate()
        .map(|(rank, epic)| EpicTag {
            id: epic.id,
            name: epic.draft.text.clone(),
            color: rank % EPIC_COLORS,
            done: epic.draft.status.kind() == ItemStatus::Done,
        })
        .collect()
}

fn counts(children: &[&BacklogItem]) -> Vec<StatusCount> {
    [
        ItemStatus::Backlog,
        ItemStatus::InProgress,
        ItemStatus::Blocked,
        ItemStatus::Done,
        ItemStatus::Cancelled,
    ]
    .into_iter()
    .map(|status| StatusCount {
        status,
        count: children
            .iter()
            .filter(|child| child.draft.status.kind() == status)
            .count(),
    })
    .filter(|entry| entry.count > 0)
    .collect()
}

#[expect(clippy::too_many_arguments, reason = "the facts one card is read from")]
fn card(
    item: &BacklogItem,
    tasks: &BTreeMap<i64, &TaskCard>,
    waiting: &[i64],
    today: &BacklogDate,
    all: &[BacklogItem],
    epic: Option<i64>,
    marks: &Marks,
    started: &BTreeSet<i64>,
) -> Card {
    let task = item
        .task
        .as_ref()
        .and_then(|linked| tasks.get(&linked.id))
        .map(|task| (*task).clone());
    let in_progress = item.draft.status == BacklogStatus::InProgress;
    let analyzer = in_progress && marks.analyzing.contains(&item.id);
    let analysis_next =
        item.draft.status == BacklogStatus::Backlog && marks.analysis_queue.contains(&item.id);
    let planned = epic.is_some_and(|parent| started.contains(&parent))
        && match &item.draft.status {
            BacklogStatus::Backlog => true,
            BacklogStatus::Blocked(block) => block.reason == BlockReason::Depends,
            BacklogStatus::InProgress | BacklogStatus::Done | BacklogStatus::Cancelled => false,
        };
    let drift = in_progress
        && task
            .as_ref()
            .is_none_or(|task| matches!(task.status, TaskStatus::Failed | TaskStatus::Dropped));
    Card {
        lane: epic.map_or_else(|| lane_key(&item.draft.project), epic_lane_key),
        project_lane: lane_key(&item.draft.project),
        deps: item
            .deps
            .iter()
            .filter_map(|id| all.iter().find(|other| other.id == *id))
            .map(|other| {
                DepLabel::of(
                    other,
                    &DepFacts {
                        awaiting_install: item.uninstalled_deps.contains(&other.id),
                        ..dep_facts(other, all, marks, today)
                    },
                )
            })
            .collect(),
        waiting: waiting.contains(&item.id),
        held: item
            .draft
            .not_before
            .as_ref()
            .is_some_and(|date| date > today),
        drift,
        analyzer,
        analysis_next,
        analysis_ready: marks.analysis_ready.contains(&item.id)
            && item.draft.status.kind() == ItemStatus::Blocked,
        analyzed: marks.analyzed.contains(&item.id),
        planned,
        pause: pause_card(item, all, marks),
        stage_label: None,
        task,
        item: item.clone(),
    }
}

fn pause_card(item: &BacklogItem, all: &[BacklogItem], marks: &Marks) -> Option<PauseCard> {
    let block = item
        .draft
        .status
        .block()
        .filter(|block| block.reason.is_pause())?;
    let waits_on = (block.reason == BlockReason::DepPaused)
        .then(|| {
            item.deps.iter().copied().find(|dep| {
                all.iter().any(|other| {
                    other.id == *dep
                        && other
                            .draft
                            .status
                            .block()
                            .is_some_and(|block| block.reason == BlockReason::Paused)
                })
            })
        })
        .flatten();
    Some(PauseCard {
        since: marks.paused_since.get(&item.id).cloned(),
        dependents: all
            .iter()
            .filter(|other| other.draft.status.is_open() && other.deps.contains(&item.id))
            .count(),
        waits_on,
    })
}

fn column(key: &'static str, cards: &[Card]) -> Column {
    let mut mine: Vec<Card> = cards
        .iter()
        .filter(|card| stage_of(card) == key)
        .cloned()
        .collect();
    mine.sort_by_key(|card| (!needs_you(card), card.held, sub_stage(card, key)));
    for card in &mut mine {
        card.stage_label = stage_label(card, key);
    }
    Column {
        key,
        status: column_status(key),
        count: mine.len(),
        waiting: mine
            .iter()
            .filter(|card| match key {
                "in_progress" => card.task.as_ref().is_some_and(|task| task.waits),
                "standing" => needs_you(card),
                _ => false,
            })
            .count(),
        counted: mine.len(),
        cards: mine,
        limit: None,
        over: false,
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

    use super::*;
    use crate::backlog::{
        BacklogDraft, BacklogOwner, Block, BlockReason, ItemKind, LinkedTask, ReturnTo,
    };

    const GO: &str = "2026-12-09T00:00:00Z";

    fn date(text: &str) -> BacklogDate {
        BacklogDate::parse(text).unwrap()
    }

    fn item(
        id: i64,
        project: &str,
        status: BacklogStatus,
        task: Option<(i64, TaskState)>,
    ) -> BacklogItem {
        BacklogItem {
            loop_spec: None,
            id,
            position: id,
            task: task.map(|(task, state)| LinkedTask {
                id: task,
                name: format!("{project}-t{task}"),
                state,
            }),
            kind: ItemKind::Item,
            parent: None,
            deps: Vec::new(),
            uninstalled_deps: Vec::new(),
            go_at: None,
            results_read_at: None,
            title: String::new(),
            draft: BacklogDraft {
                project: project.to_owned(),
                section: None,
                text: format!("item {id}"),
                notes: vec!["analyzed: no split needed".to_owned()],
                status,
                owner: BacklogOwner::Agent,
                added: None,
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn blocked() -> BacklogStatus {
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Decision,
            note: None,
            before: ReturnTo::Backlog,
        })
    }

    fn task(id: i64, status: TaskStatus) -> TaskCard {
        TaskCard {
            id,
            name: format!("headwork-t{id}"),
            project: "headwork".to_owned(),
            state: TaskState::Working,
            status,
            model: "sonnet".to_owned(),
            effort: "medium".to_owned(),
            review_plan: None,
            review: None,
            prs: Vec::new(),
            pr_badges: Vec::new(),
            parts: 0,
            asking_parts: Vec::new(),
            tokens: 0,
            estimate: None,
            findings: 0,
            waiting_for: None,
            silent: false,
            dead_dependency: None,
            updated_at: String::new(),
            waits: false,
            keep: false,
        }
    }

    fn stage(board: &Kanban, key: &str) -> Vec<i64> {
        board
            .columns
            .iter()
            .find(|column| column.key == key)
            .expect("column")
            .cards
            .iter()
            .map(|card| card.item.id)
            .collect()
    }

    fn in_progress_board(status: TaskStatus, mutate: impl FnOnce(&mut TaskCard)) -> Kanban {
        let items = [item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((7, TaskState::Working)),
        )];
        let mut card = task(7, status);
        mutate(&mut card);
        build(
            &items,
            &[card],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        )
    }

    #[test]
    fn a_waiting_task_holds_no_in_progress_place_and_counts_against_needs_you() {
        let limits = [
            (ColumnKey::InProgress, NonZeroU32::new(5).unwrap()),
            (ColumnKey::NeedsYou, NonZeroU32::new(3).unwrap()),
        ];
        let table = [
            (vec![false, false, false], 3, 0, true),
            (vec![false, false, true, true], 2, 2, true),
            (vec![true, true, true, true, true, true], 0, 6, false),
            (vec![false, false, false, false, false, true], 5, 1, false),
        ];
        for (waits, active, waiting, allowed) in table {
            let ids: Vec<i64> = (1..=i64::try_from(waits.len()).unwrap()).collect();
            let items: Vec<BacklogItem> = ids.iter().map(|id| working_item(*id)).collect();
            let tasks: Vec<TaskCard> = ids
                .iter()
                .zip(&waits)
                .map(|(id, waits)| {
                    let mut card = task(id + 100, TaskStatus::Working);
                    card.waits = *waits;
                    card
                })
                .collect();
            let board = board_with(&items, &tasks, &Marks::default());
            let wip = board.wip(limits);
            assert_eq!(wip.count(ColumnKey::InProgress), active, "{waits:?} active");
            assert_eq!(wip.waiting(), waiting, "{waits:?} waiting");
            assert_eq!(
                wip.count(ColumnKey::NeedsYou),
                waiting,
                "{waits:?} needs you"
            );
            assert_eq!(wip.pull_allowed(), allowed, "{waits:?} pull");
            let column = board
                .columns
                .iter()
                .find(|column| column.key == "in_progress")
                .unwrap();
            assert_eq!(column.count, waits.len(), "the cards stay in the column");
            assert_eq!(column.waiting, waiting, "{waits:?} column");
        }
    }

    #[test]
    fn a_standing_session_takes_its_open_item_to_standing_whatever_else_holds() {
        let blocked = item(
            2,
            "headwork",
            block_of(BlockReason::Decision, ReturnTo::Backlog),
            Some((102, TaskState::Working)),
        );
        let done = item(
            3,
            "headwork",
            BacklogStatus::Done,
            Some((103, TaskState::Working)),
        );
        let tasks: Vec<TaskCard> = [
            (101, TaskStatus::Working, true),
            (102, TaskStatus::Failed, false),
            (103, TaskStatus::Working, false),
            (104, TaskStatus::Working, false),
        ]
        .into_iter()
        .map(|(id, status, waits)| {
            let mut card = task(id, status);
            card.keep = true;
            card.waits = waits;
            card
        })
        .collect();
        let board = board_with(&[working_item(1), blocked, done], &tasks, &Marks::default());
        let mut ids = stage(&board, "standing");
        ids.sort_unstable();
        assert_eq!(ids, [1, 2], "the open items");
        assert!(stage(&board, "in_progress").is_empty(), "none in progress");
        let wip = board.wip([]);
        assert_eq!(wip.count(ColumnKey::Standing), 2);
        assert_eq!(wip.count(ColumnKey::InProgress), 0);
        assert_eq!(
            wip.count(ColumnKey::NeedsYou),
            0,
            "an idle one needs nobody"
        );
        assert_eq!(wip.waiting(), 0, "no In progress card waits");
        assert_eq!(
            board.unlinked.iter().map(task_stage).collect::<Vec<_>>(),
            ["standing"],
            "an unlinked one stands too"
        );
    }

    #[test]
    fn only_a_standing_session_that_asks_counts_against_needs_you() {
        for (status, needs) in [(TaskStatus::Working, 0), (TaskStatus::NeedsYou, 1)] {
            let mut card = task(101, status);
            card.keep = true;
            card.waits = true;
            let wip = board_with(&[working_item(1)], &[card], &Marks::default()).wip([]);
            assert_eq!(wip.count(ColumnKey::NeedsYou), needs, "{status:?}");
        }
    }

    #[test]
    fn the_needs_you_column_and_the_waiting_tasks_add_up() {
        let blocked = item(
            9,
            "headwork",
            block_of(BlockReason::Decision, ReturnTo::Backlog),
            None,
        );
        let mut card = task(101, TaskStatus::Working);
        card.waits = true;
        let board = board_with(&[blocked, working_item(1)], &[card], &Marks::default());
        let wip = board.wip([]);
        assert_eq!(wip.count(ColumnKey::NeedsYou), 2);
        assert_eq!(wip.count(ColumnKey::InProgress), 0);
    }

    #[test]
    fn every_task_status_lands_in_its_column() {
        let table = [
            (TaskStatus::Working, "in_progress"),
            (TaskStatus::InReview, "in_progress"),
            (TaskStatus::Finished, "in_progress"),
            (TaskStatus::Queued, "in_progress"),
            (TaskStatus::Parked, "on_hold"),
            (TaskStatus::Interrupted, "on_hold"),
            (TaskStatus::Failed, "on_hold"),
            (TaskStatus::Dropped, "on_hold"),
        ];
        for (status, key) in table {
            let board = in_progress_board(status, |_| {});
            assert_eq!(stage(&board, key), vec![1], "{status}");
            let drift = board
                .columns
                .iter()
                .flat_map(|column| &column.cards)
                .any(|card| card.drift);
            assert_eq!(
                drift,
                matches!(status, TaskStatus::Failed | TaskStatus::Dropped),
                "drift mark for {status}"
            );
        }
    }

    #[test]
    fn a_task_that_asks_the_user_stays_in_the_column_of_its_real_stage() {
        let table = [
            (TaskState::Working, 0, false, "in_progress"),
            (TaskState::Queued, 0, false, "in_progress"),
            (TaskState::InReview, 0, true, "in_progress"),
            (TaskState::Working, 0, true, "in_progress"),
            (TaskState::Merged, 0, false, "in_progress"),
            (TaskState::Working, 2, true, "in_progress"),
        ];
        for (state, parts, pr, key) in table {
            let board = in_progress_board(TaskStatus::NeedsYou, |card| {
                card.state = state;
                card.parts = parts;
                if pr {
                    card.prs = vec!["https://example.test/pr/1".to_owned()];
                }
            });
            assert_eq!(stage(&board, key), vec![1], "{state:?} with {parts} parts");
            assert!(
                needs_you(
                    &board
                        .columns
                        .iter()
                        .flat_map(|column| &column.cards)
                        .next()
                        .expect("card")
                        .clone()
                ),
                "the badge"
            );
        }
    }

    #[test]
    fn cards_that_need_the_user_come_first_in_their_column() {
        let items = [
            item(
                1,
                "headwork",
                BacklogStatus::InProgress,
                Some((7, TaskState::Working)),
            ),
            item(
                2,
                "headwork",
                BacklogStatus::InProgress,
                Some((8, TaskState::Working)),
            ),
        ];
        let mut asking = task(8, TaskStatus::NeedsYou);
        asking.state = TaskState::Working;
        let board = build(
            &items,
            &[task(7, TaskStatus::Working), asking],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        assert_eq!(stage(&board, "in_progress"), vec![2, 1], "needs you first");
    }

    #[test]
    fn queued_cards_say_what_they_wait_for() {
        let mut waiting = task(7, TaskStatus::Queued);
        waiting.waiting_for = Some("cpu".to_owned());
        let board = in_progress_board(TaskStatus::Queued, |card| *card = waiting.clone());
        let label = board.columns[2].cards[0].stage_label.clone();
        assert_eq!(
            label.as_deref(),
            Some("queued, waits for slot cpu"),
            "slot wait"
        );
    }

    #[test]
    fn an_in_progress_item_without_a_live_task_is_drift() {
        let items = [
            item(1, "headwork", BacklogStatus::InProgress, None),
            item(
                2,
                "headwork",
                BacklogStatus::InProgress,
                Some((9, TaskState::Closed)),
            ),
        ];
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        assert_eq!(stage(&board, "on_hold"), vec![1, 2], "both on hold");
        assert!(
            board.columns[5].cards.iter().all(|card| card.drift),
            "drift mark"
        );
    }

    #[test]
    fn the_project_filter_keeps_unlinked_tasks_of_prefix_overlapping_projects_apart() {
        let mut site = task(8, TaskStatus::Queued);
        site.name = "me-sim-site-foo".to_owned();
        site.project = "me-sim-site".to_owned();
        let mut sim = task(9, TaskStatus::Queued);
        sim.name = "me-sim-bar".to_owned();
        sim.project = "me-sim".to_owned();
        let board = build(
            &[],
            &[site, sim],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options {
                project: Some("me-sim".to_owned()),
                ..Options::default()
            },
        );
        assert_eq!(
            board
                .unlinked
                .iter()
                .map(|task| task.id)
                .collect::<Vec<_>>(),
            vec![9]
        );
    }

    #[test]
    fn a_task_no_item_links_is_unlinked() {
        let items = [item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((7, TaskState::Working)),
        )];
        let board = build(
            &items,
            &[task(7, TaskStatus::Working), task(8, TaskStatus::Queued)],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        assert_eq!(
            board
                .unlinked
                .iter()
                .map(|task| task.id)
                .collect::<Vec<_>>(),
            vec![8]
        );
    }

    #[test]
    fn finished_items_are_no_cards_and_have_no_column() {
        let mut items: Vec<BacklogItem> = (1..=3)
            .map(|id| item(id, "headwork", BacklogStatus::Done, None))
            .collect();
        items.push(item(30, "headwork", BacklogStatus::Cancelled, None));
        let mut open = item(31, "headwork", BacklogStatus::Backlog, None);
        open.go_at = Some(GO.to_owned());
        items.push(open);
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        assert_eq!(board.columns.len(), 7, "seven columns");
        let cards: usize = board.columns.iter().map(|column| column.cards.len()).sum();
        assert_eq!(cards, 1, "only the open item is a card");
        assert!(board.recent.is_empty(), "the caller fills the strip");
    }

    #[test]
    fn held_items_sort_last_and_blocked_has_its_column() {
        let mut held = item(1, "headwork", BacklogStatus::Backlog, None);
        held.go_at = Some(GO.to_owned());
        held.draft.not_before = Some(date("2026-12-01"));
        let mut free = item(2, "headwork", BacklogStatus::Backlog, None);
        free.go_at = Some(GO.to_owned());
        let items = [held, free, item(3, "headwork", blocked(), None)];
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        let ids: Vec<i64> = board.columns[1]
            .cards
            .iter()
            .map(|card| card.item.id)
            .collect();
        assert_eq!(ids, vec![2, 1], "held last");
        assert!(board.columns[1].cards[1].held, "held flag");
        assert_eq!(
            board.columns[3].cards.len(),
            1,
            "a decision block is in Needs you"
        );
    }

    #[test]
    fn lanes_are_projects_and_the_filter_narrows_them() {
        let mut first = item(1, "me-sim", BacklogStatus::Backlog, None);
        first.go_at = Some(GO.to_owned());
        let mut second = item(2, "headwork", BacklogStatus::Backlog, None);
        second.go_at = Some(GO.to_owned());
        let items = [first, second];
        let all = build(
            &items,
            &[],
            &[2],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        let keys: Vec<&str> = all.lanes.iter().map(|lane| lane.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["project:headwork", "project:me-sim"],
            "sorted lanes"
        );
        assert_eq!(all.waiting, vec![2], "waiting passed on");
        assert!(
            all.columns[1]
                .cards
                .iter()
                .any(|card| card.item.id == 2 && card.waiting),
            "waiting flag"
        );
        let one = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options {
                project: Some("me-sim".to_owned()),
                ..Options::default()
            },
        );
        assert_eq!(one.lanes.len(), 1, "one lane");
        assert_eq!(one.columns[1].count, 1, "one card");
    }

    fn epic(id: i64, project: &str) -> BacklogItem {
        let mut epic = item(id, project, BacklogStatus::Backlog, None);
        epic.kind = ItemKind::Epic;
        epic
    }

    fn child(
        id: i64,
        project: &str,
        parent: i64,
        status: BacklogStatus,
        task: Option<i64>,
    ) -> BacklogItem {
        let mut child = item(
            id,
            project,
            status,
            task.map(|task| (task, TaskState::Working)),
        );
        child.parent = Some(parent);
        child
    }

    #[test]
    fn an_epic_is_a_lane_with_its_children_counted_and_their_tokens_summed() {
        let mut go = item(5, "headwork", BacklogStatus::Backlog, None);
        go.go_at = Some(GO.to_owned());
        let mut idle = child(2, "headwork", 1, BacklogStatus::Backlog, None);
        idle.go_at = Some(GO.to_owned());
        let items = [
            epic(1, "headwork"),
            idle,
            child(3, "me-sim", 1, BacklogStatus::InProgress, Some(7)),
            child(4, "headwork", 1, BacklogStatus::Done, Some(8)),
            go,
        ];
        let spend = BTreeMap::from([(7, 300), (8, 1200), (9, 5)]);
        let board = build(
            &items,
            &[task(7, TaskStatus::Working)],
            &[],
            &spend,
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        let keys: Vec<&str> = board.lanes.iter().map(|lane| lane.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["project:headwork", "epic:1", "project:me-sim"],
            "a project lane per card project, the epic after its project"
        );
        let head = board.lanes[1].epic.as_ref().expect("epic head");
        assert_eq!(
            board
                .epics
                .iter()
                .map(|tag| (tag.id, tag.color))
                .collect::<Vec<_>>(),
            vec![(1, 0)],
            "the first epic takes the first colour"
        );
        assert_eq!(head.tokens, 1500, "summed tokens");
        let mut shared = items.to_vec();
        shared.push(child(6, "headwork", 1, BacklogStatus::Done, Some(8)));
        let again = build(
            &shared,
            &[],
            &[],
            &spend,
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        assert_eq!(
            again.lanes[1].epic.as_ref().expect("head").tokens,
            1500,
            "a task shared by two children counts once"
        );
        let counts: Vec<(ItemStatus, usize)> = head
            .counts
            .iter()
            .map(|entry| (entry.status, entry.count))
            .collect();
        assert_eq!(
            counts,
            vec![
                (ItemStatus::Backlog, 1),
                (ItemStatus::InProgress, 1),
                (ItemStatus::Done, 1)
            ],
            "counts by status"
        );
        let lane_of = |id: i64| {
            board
                .columns
                .iter()
                .flat_map(|column| column.cards.iter())
                .find(|card| card.item.id == id)
                .map(|card| card.lane.clone())
        };
        assert_eq!(
            lane_of(3).as_deref(),
            Some("epic:1"),
            "child outside the epic's project"
        );
        assert_eq!(
            lane_of(5).as_deref(),
            Some("project:headwork"),
            "loose item"
        );
        assert_eq!(lane_of(1), None, "the epic is no card");
        let project_lane = board
            .columns
            .iter()
            .flat_map(|column| column.cards.iter())
            .find(|card| card.item.id == 2)
            .map(|card| card.project_lane.clone());
        assert_eq!(
            project_lane.as_deref(),
            Some("project:headwork"),
            "a child keeps its project lane"
        );
    }

    #[test]
    fn a_project_filter_keeps_the_epic_of_a_child_it_shows() {
        let mut shown = child(3, "me-sim", 1, BacklogStatus::Backlog, None);
        shown.go_at = Some(GO.to_owned());
        let items = [epic(1, "headwork"), shown];
        let options = Options {
            project: Some("me-sim".to_owned()),
            ..Options::default()
        };
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &options,
        );
        let keys: Vec<&str> = board.lanes.iter().map(|lane| lane.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["epic:1", "project:me-sim"],
            "the epic's lane and the child's project"
        );
        assert_eq!(board.columns[1].count, 1, "the child shows");
    }

    #[test]
    fn a_card_carries_its_dependencies_with_their_status() {
        let mut waiting = item(1, "headwork", BacklogStatus::Backlog, None);
        waiting.go_at = Some(GO.to_owned());
        waiting.deps = vec![2, 3, 99];
        let items = [
            waiting,
            item(2, "headwork", BacklogStatus::Done, None),
            item(3, "headwork", BacklogStatus::InProgress, None),
        ];
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            &Marks::default(),
            &Options::default(),
        );
        let labels: Vec<(i64, ItemStatus)> = board.columns[1].cards[0]
            .deps
            .iter()
            .map(|dep| (dep.id, dep.status))
            .collect();
        assert_eq!(
            labels,
            vec![(2, ItemStatus::Done), (3, ItemStatus::InProgress)],
            "gone item left out"
        );
    }

    fn ids(column: &Column) -> Vec<i64> {
        column.cards.iter().map(|card| card.item.id).collect()
    }

    fn column_ids(board: &Kanban, key: &str) -> Vec<i64> {
        let column = board
            .columns
            .iter()
            .find(|column| column.key == key)
            .expect("column");
        let mut found = ids(column);
        found.sort_unstable();
        found
    }

    fn block_of(reason: BlockReason, before: ReturnTo) -> BacklogStatus {
        BacklogStatus::Blocked(Block {
            reason,
            note: None,
            before,
        })
    }

    fn with_parent(mut item: BacklogItem, parent: i64) -> BacklogItem {
        item.parent = Some(parent);
        item
    }

    fn epic_with(id: i64, status: BacklogStatus) -> BacklogItem {
        let mut epic = item(id, "headwork", status, None);
        epic.kind = ItemKind::Epic;
        epic
    }

    fn column_of_id(board: &Kanban, id: i64) -> Option<&'static str> {
        board.columns.iter().find_map(|column| {
            let found = column.cards.iter().any(|card| card.item.id == id);
            found.then_some(column.key)
        })
    }

    fn board_marked(items: &[BacklogItem], marks: &Marks) -> Kanban {
        build(
            items,
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            marks,
            &Options::default(),
        )
    }

    #[test]
    fn the_analyzed_mark_reaches_the_card_only_for_logged_analyses() {
        let marks = Marks {
            analyzed: BTreeSet::from([1]),
            ..Marks::default()
        };
        let mut first = item(1, "demo", BacklogStatus::Backlog, None);
        first.go_at = Some(GO.to_owned());
        let mut second = item(2, "demo", BacklogStatus::Backlog, None);
        second.go_at = Some(GO.to_owned());
        let board = board_marked(&[first, second], &marks);
        let flags: Vec<(i64, bool)> = board.columns[1]
            .cards
            .iter()
            .map(|card| (card.item.id, card.analyzed))
            .collect();
        assert_eq!(flags, [(1, true), (2, false)], "analyzed flags");
    }

    #[test]
    fn every_column_key_has_its_screen_name_and_an_item_stage_follows_its_status() {
        let names: Vec<&str> = COLUMN_KEYS.iter().map(|key| stage_name(key)).collect();
        assert_eq!(
            names,
            [
                "Analyze",
                "To Do",
                "In progress",
                "Needs you",
                "On hold",
                "Paused",
                "Standing"
            ],
            "names"
        );
    }

    #[test]
    fn paused_items_and_their_waiting_dependants_stand_in_the_paused_column_with_since_dependents_and_the_paused_dep()
     {
        let paused = || {
            BacklogStatus::Blocked(Block {
                reason: BlockReason::Paused,
                note: Some("after the release".to_owned()),
                before: ReturnTo::Backlog,
            })
        };
        let first = item(1, "headwork", paused(), None);
        let mut second = item(
            2,
            "headwork",
            block_of(BlockReason::DepPaused, ReturnTo::Backlog),
            None,
        );
        second.deps = vec![1];
        let mut third = item(
            3,
            "headwork",
            block_of(BlockReason::DepPaused, ReturnTo::Backlog),
            None,
        );
        third.deps = vec![1];
        let mut done = item(4, "headwork", BacklogStatus::Done, None);
        done.deps = vec![1];
        let lost = item(
            5,
            "headwork",
            block_of(BlockReason::TaskLost, ReturnTo::InProgress),
            None,
        );
        let mut marks = Marks::default();
        marks
            .paused_since
            .insert(1, "2026-12-01T10:00:00Z".to_owned());
        let board = build(
            &[first, second, third, done, lost],
            &[],
            &[],
            &BTreeMap::new(),
            &date("2026-12-05"),
            &marks,
            &Options::default(),
        );
        let column = |key| {
            board
                .columns
                .iter()
                .find(|column| column.key == key)
                .unwrap()
        };
        let paused_column = column("paused");
        assert_eq!(paused_column.status, ItemStatus::Blocked);
        let ids: Vec<i64> = paused_column
            .cards
            .iter()
            .map(|card| card.item.id)
            .collect();
        assert_eq!(ids, [1, 2, 3], "paused and dep_paused, nothing else");
        let card = &paused_column.cards[0];
        assert_eq!(
            card.pause,
            Some(PauseCard {
                since: Some("2026-12-01T10:00:00Z".to_owned()),
                dependents: 2,
                waits_on: None,
            }),
            "the done dependant is not counted"
        );
        assert_eq!(card.stage_label.as_deref(), Some("paused"));
        let waiting = &paused_column.cards[1];
        assert_eq!(
            waiting.pause.as_ref().and_then(|pause| pause.waits_on),
            Some(1)
        );
        assert_eq!(waiting.stage_label.as_deref(), Some("waits on paused #1"));
        let needs: Vec<i64> = column("needs_you")
            .cards
            .iter()
            .map(|card| card.item.id)
            .collect();
        assert_eq!(needs, [5], "a lost task needs you");
        assert!(column("needs_you").cards[0].pause.is_none());
    }

    #[test]
    fn the_columns_are_the_seven_stages_in_order() {
        let board = board_marked(&[], &Marks::default());
        let keys: Vec<&str> = board.columns.iter().map(|column| column.key).collect();
        assert_eq!(
            keys,
            [
                "analyze",
                "todo",
                "in_progress",
                "needs_you",
                "on_hold",
                "paused",
                "standing"
            ]
        );
    }

    #[test]
    fn an_item_in_progress_under_its_analyzer_is_in_analyze_and_one_without_a_task_is_on_hold() {
        let analyzed = item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((7, TaskState::Working)),
        );
        let worked = item(
            2,
            "headwork",
            BacklogStatus::InProgress,
            Some((8, TaskState::Working)),
        );
        let marks = Marks {
            analyzing: BTreeSet::from([1]),
            analysis_ready: BTreeSet::new(),
            ..Marks::default()
        };
        let board = board_marked(&[analyzed, worked], &marks);
        assert_eq!(column_ids(&board, "analyze"), vec![1], "analyzing");
        assert_eq!(label_of(&board, 1).as_deref(), Some("analyzing"));
        assert_eq!(column_ids(&board, "on_hold"), vec![2], "no task");
    }

    #[test]
    fn a_decision_block_needs_you_and_the_analysis_ones_are_marked_ready() {
        let ready = item(1, "headwork", blocked(), None);
        let churn = item(2, "headwork", blocked(), None);
        let lost = item(
            3,
            "headwork",
            block_of(BlockReason::TaskLost, ReturnTo::InProgress),
            None,
        );
        let event = item(
            4,
            "headwork",
            block_of(BlockReason::Event, ReturnTo::Backlog),
            None,
        );
        let marks = Marks {
            analyzing: BTreeSet::new(),
            analysis_ready: BTreeSet::from([1]),
            ..Marks::default()
        };
        let board = board_marked(&[ready, churn, lost, event], &marks);
        assert_eq!(column_ids(&board, "needs_you"), vec![1, 2, 3], "needs you");
        assert_eq!(column_ids(&board, "on_hold"), vec![4], "on hold");
        let review = &board.columns[3].cards;
        let flags: Vec<(i64, bool)> = review
            .iter()
            .map(|card| (card.item.id, card.analysis_ready))
            .collect();
        assert!(flags.contains(&(1, true)), "the analysis block is ready");
        assert!(flags.contains(&(2, false)), "another decision is not");
    }

    #[test]
    fn the_children_of_a_started_epic_that_have_not_begun_are_planned_to_do() {
        let started = epic_with(9, BacklogStatus::InProgress);
        let waiting = with_parent(item(1, "headwork", BacklogStatus::Backlog, None), 9);
        let after = with_parent(
            item(
                2,
                "headwork",
                block_of(BlockReason::Depends, ReturnTo::Backlog),
                None,
            ),
            9,
        );
        let cancelled_dep = with_parent(
            item(
                3,
                "headwork",
                block_of(BlockReason::DepCancelled, ReturnTo::Backlog),
                None,
            ),
            9,
        );
        let idle = epic_with(10, BacklogStatus::Backlog);
        let held = with_parent(item(4, "headwork", BacklogStatus::Backlog, None), 10);
        let board = board_marked(
            &[started, waiting, after, cancelled_dep, idle, held],
            &Marks::default(),
        );
        assert_eq!(column_ids(&board, "todo"), vec![1, 2], "planned");
        assert_eq!(
            column_ids(&board, "needs_you"),
            vec![3],
            "a cancelled dependency blocks"
        );
        assert_eq!(
            column_of_id(&board, 4),
            None,
            "a child of an epic not started is an idea, no card"
        );
    }

    #[test]
    fn the_children_of_a_backlog_epic_with_a_go_are_planned_to_do_and_those_of_one_without_are_no_cards()
     {
        let mut go = epic_with(9, BacklogStatus::Backlog);
        go.go_at = Some(GO.to_owned());
        let free = with_parent(item(1, "headwork", BacklogStatus::Backlog, None), 9);
        let mut after = with_parent(
            item(
                2,
                "headwork",
                block_of(BlockReason::Depends, ReturnTo::Backlog),
                None,
            ),
            9,
        );
        after.deps = vec![1];
        let plain = epic_with(10, BacklogStatus::Backlog);
        let idle = with_parent(item(3, "headwork", BacklogStatus::Backlog, None), 10);
        let blocked_epic = epic_with(11, blocked());
        let held = with_parent(item(4, "headwork", BacklogStatus::Backlog, None), 11);
        let board = board_marked(
            &[go, free, after, plain, idle, blocked_epic, held],
            &Marks::default(),
        );
        assert_eq!(
            column_ids(&board, "todo"),
            vec![1, 2],
            "children of the go epic"
        );
        assert_eq!(label_of(&board, 1).as_deref(), Some("planned"), "free");
        assert_eq!(
            label_of(&board, 2).as_deref(),
            Some("waits for #1"),
            "after #1"
        );
        assert_eq!(column_of_id(&board, 3), None, "no go epic: no card");
        assert_eq!(
            column_of_id(&board, 4),
            None,
            "a blocked epic is not started: no card"
        );
    }

    mod every_item_once {
        use proptest::prelude::*;

        use super::*;

        fn status_of(code: u8) -> BacklogStatus {
            match code {
                0 => BacklogStatus::Backlog,
                1 => BacklogStatus::InProgress,
                2 => blocked(),
                3 => block_of(BlockReason::Depends, ReturnTo::Backlog),
                4 => block_of(BlockReason::TaskLost, ReturnTo::InProgress),
                5 => BacklogStatus::Done,
                _ => BacklogStatus::Cancelled,
            }
        }

        proptest! {
            #[test]
            fn each_card_is_in_exactly_one_column(
                codes in proptest::collection::vec((0u8..7, any::<bool>(), 0usize..4, any::<bool>()), 0..40),
            ) {
                let mut items: Vec<BacklogItem> = Vec::new();
                let mut marks = Marks::default();
                for (index, (code, is_epic, parent, marked)) in codes.iter().enumerate() {
                    let id = i64::try_from(index).unwrap() + 1;
                    let mut made = item(id, "headwork", status_of(*code), None);
                    made.go_at = Some(GO.to_owned());
                    if *is_epic {
                        made.kind = ItemKind::Epic;
                    } else if let Some(epic) = items.iter().filter(|other| other.kind == ItemKind::Epic).nth(*parent) {
                        made.parent = Some(epic.id);
                    }
                    if *marked {
                        marks.analyzing.insert(id);
                        marks.analysis_ready.insert(id);
                    }
                    items.push(made);
                }
                let options = Options::default();
                let board = build(&items, &[], &[], &BTreeMap::new(), &date("2026-11-28"), &marks, &options);
                let mut seen: Vec<i64> = Vec::new();
                for column in &board.columns {
                    seen.extend(column.cards.iter().map(|card| card.item.id));
                }
                seen.sort_unstable();
                let want: Vec<i64> = items
                    .iter()
                    .filter(|item| {
                        item.draft.status.kind().is_open()
                            && (item.kind == ItemKind::Item
                                || match item.draft.status.kind() {
                                    ItemStatus::InProgress => marks.analyzing.contains(&item.id),
                                    ItemStatus::Blocked => true,
                                    ItemStatus::Backlog | ItemStatus::Done | ItemStatus::Cancelled => false,
                                })
                    })
                    .map(|item| item.id)
                    .collect();
                prop_assert_eq!(seen, want);
            }
        }
    }

    #[test]
    fn an_epic_under_analysis_or_in_review_is_a_card_and_its_children_are_not_planned_yet() {
        let analyzing = epic_with(9, BacklogStatus::InProgress);
        let child = with_parent(item(1, "headwork", BacklogStatus::Backlog, None), 9);
        let marks = Marks {
            analyzing: BTreeSet::from([9]),
            analysis_ready: BTreeSet::new(),
            ..Marks::default()
        };
        let board = board_marked(&[analyzing, child], &marks);
        assert_eq!(column_ids(&board, "analyze"), vec![9], "the epic is a card");
        assert_eq!(
            column_of_id(&board, 1),
            None,
            "its child is no Planned card yet"
        );
        let reviewed = epic_with(9, blocked());
        let ready = Marks {
            analyzing: BTreeSet::new(),
            analysis_ready: BTreeSet::from([9]),
            ..Marks::default()
        };
        let board = board_marked(&[reviewed], &ready);
        assert_eq!(
            column_ids(&board, "needs_you"),
            vec![9],
            "the reviewed epic is a card"
        );
        let started = epic_with(9, BacklogStatus::InProgress);
        let board = board_marked(&[started], &Marks::default());
        assert!(
            column_ids(&board, "todo").is_empty(),
            "a started epic is a lane only"
        );
    }

    #[test]
    fn every_stage_branch_has_its_column() {
        let started = epic_with(9, BacklogStatus::InProgress);
        let table = [
            (
                with_parent(
                    item(
                        2,
                        "headwork",
                        block_of(BlockReason::Depends, ReturnTo::Backlog),
                        None,
                    ),
                    9,
                ),
                "todo",
            ),
            (
                item(
                    3,
                    "headwork",
                    block_of(BlockReason::Partial, ReturnTo::InProgress),
                    None,
                ),
                "needs_you",
            ),
            (
                item(
                    4,
                    "headwork",
                    block_of(BlockReason::Depends, ReturnTo::InProgress),
                    None,
                ),
                "on_hold",
            ),
            (
                item(
                    5,
                    "headwork",
                    block_of(BlockReason::DepCancelled, ReturnTo::Backlog),
                    None,
                ),
                "needs_you",
            ),
            (
                item(6, "headwork", BacklogStatus::InProgress, None),
                "analyze",
            ),
        ];
        for (card_item, key) in table {
            let id = card_item.id;
            let marks = Marks {
                analyzing: BTreeSet::from([6]),
                analysis_ready: BTreeSet::new(),
                ..Marks::default()
            };
            let board = board_marked(&[started.clone(), card_item], &marks);
            assert_eq!(column_of_id(&board, id), Some(key), "item {id}");
        }
        let idea = item(7, "headwork", BacklogStatus::Backlog, None);
        let board = board_marked(&[started, idea], &Marks::default());
        assert_eq!(
            column_of_id(&board, 7),
            None,
            "an idea with no go is no card"
        );
    }

    #[test]
    fn epic_colours_follow_the_rank_by_id_round_the_palette() {
        let items: Vec<BacklogItem> = (1..=14).map(|id| epic(id, "p")).collect();
        let board = build(
            &items,
            &[],
            &[],
            &BTreeMap::new(),
            &BacklogDate::parse("2026-11-28").expect("date"),
            &Marks::default(),
            &Options::default(),
        );
        let colors: Vec<usize> = board.epics.iter().map(|tag| tag.color).collect();
        assert_eq!(colors[..3], [0, 1, 2], "ranks");
        assert_eq!(colors[EPIC_COLORS], 0, "the palette starts over");
        assert_eq!(
            colors[..EPIC_COLORS].iter().collect::<BTreeSet<_>>().len(),
            EPIC_COLORS,
            "unique within one palette"
        );
    }

    #[test]
    fn the_epic_tags_of_the_items_match_the_boards() {
        let items: Vec<BacklogItem> = (1..=14).map(|id| epic(id, "p")).collect();
        let board = board_marked(&items, &Marks::default());
        assert_eq!(epic_tags_of(&items), board.epics, "same rank rule");
    }

    #[test]
    fn an_epic_tag_says_whether_the_epic_is_done() {
        let mut finished = epic(2, "p");
        finished.draft.status = BacklogStatus::Done;
        let board = build(
            &[epic(1, "p"), finished],
            &[],
            &[],
            &BTreeMap::new(),
            &BacklogDate::parse("2026-11-28").expect("date"),
            &Marks::default(),
            &Options::default(),
        );
        let done: Vec<(i64, bool)> = board.epics.iter().map(|tag| (tag.id, tag.done)).collect();
        assert_eq!(
            done,
            [(1, false), (2, true)],
            "only the finished epic is done"
        );
        assert_eq!(
            board.lanes.len(),
            2,
            "the lane stays in the payload; the page hides it"
        );
    }

    fn board_with(items: &[BacklogItem], tasks: &[TaskCard], marks: &Marks) -> Kanban {
        build(
            items,
            tasks,
            &[],
            &BTreeMap::new(),
            &date("2026-11-28"),
            marks,
            &Options::default(),
        )
    }

    fn working_item(id: i64) -> BacklogItem {
        item(
            id,
            "headwork",
            BacklogStatus::InProgress,
            Some((id + 100, TaskState::Working)),
        )
    }

    fn label_of(board: &Kanban, id: i64) -> Option<String> {
        board
            .columns
            .iter()
            .flat_map(|column| &column.cards)
            .find(|card| card.item.id == id)
            .and_then(|card| card.stage_label.clone())
    }

    #[test]
    fn every_block_reason_lands_in_its_column() {
        let table = [
            (BlockReason::Decision, "needs_you"),
            (BlockReason::TaskLost, "needs_you"),
            (BlockReason::Partial, "needs_you"),
            (BlockReason::DepCancelled, "needs_you"),
            (BlockReason::Depends, "on_hold"),
            (BlockReason::Event, "on_hold"),
            (BlockReason::Paused, "paused"),
            (BlockReason::DepPaused, "paused"),
        ];
        for (reason, key) in table {
            let mut blocked_item = item(1, "headwork", block_of(reason, ReturnTo::Backlog), None);
            blocked_item.go_at = Some(GO.to_owned());
            assert_eq!(
                item_stage(&blocked_item),
                Some(key),
                "item_stage of {reason}"
            );
            let board = board_marked(&[blocked_item], &Marks::default());
            assert_eq!(column_of_id(&board, 1), Some(key), "{reason}");
        }
    }

    #[test]
    fn an_item_without_a_go_blocked_on_a_dependency_is_still_an_idea() {
        let depends = |before| block_of(BlockReason::Depends, before);
        let waits = |status: BacklogStatus, go: bool| {
            let mut candidate = item(1, "headwork", status, None);
            candidate.go_at = go.then(|| GO.to_owned());
            match &candidate.draft.status {
                BacklogStatus::Blocked(block) => waits_as_idea(&candidate, block),
                BacklogStatus::Backlog
                | BacklogStatus::InProgress
                | BacklogStatus::Done
                | BacklogStatus::Cancelled => false,
            }
        };
        assert!(
            waits(depends(ReturnTo::Backlog), false),
            "depends, backlog, no go"
        );
        assert!(!waits(depends(ReturnTo::Backlog), true), "go");
        assert!(
            !waits(depends(ReturnTo::InProgress), false),
            "returns to in progress"
        );
        for reason in [
            BlockReason::Decision,
            BlockReason::Event,
            BlockReason::Paused,
            BlockReason::DepCancelled,
        ] {
            assert!(
                !waits(block_of(reason, ReturnTo::Backlog), false),
                "{reason}"
            );
        }
        let idea = item(1, "headwork", depends(ReturnTo::Backlog), None);
        assert_eq!(item_stage(&idea), Some("backlog"));
        let board = board_marked(&[idea], &Marks::default());
        assert_eq!(column_of_id(&board, 1), None, "no card");
    }

    #[test]
    fn a_child_blocked_on_a_dependency_is_planned_only_under_a_started_epic_or_one_with_a_go() {
        let blocked_child = with_parent(
            item(
                2,
                "headwork",
                block_of(BlockReason::Depends, ReturnTo::Backlog),
                None,
            ),
            1,
        );
        let without_go = epic_with(1, BacklogStatus::Backlog);
        let board = board_marked(&[without_go, blocked_child.clone()], &Marks::default());
        assert_eq!(column_of_id(&board, 2), None, "no go epic: no card");
        let mut go = epic_with(1, BacklogStatus::Backlog);
        go.go_at = Some(GO.to_owned());
        let board = board_marked(&[go, blocked_child], &Marks::default());
        assert_eq!(column_of_id(&board, 2), Some("todo"), "go epic: planned");
    }

    #[test]
    fn a_block_waits_on_the_user_for_a_decision_a_lost_task_partial_work_or_a_cancelled_dependency()
    {
        let table = [
            (BlockReason::Decision, true),
            (BlockReason::TaskLost, true),
            (BlockReason::Partial, true),
            (BlockReason::DepCancelled, true),
            (BlockReason::Depends, false),
            (BlockReason::Event, false),
            (BlockReason::Paused, false),
            (BlockReason::DepPaused, false),
        ];
        for (reason, waits) in table {
            assert_eq!(reason.waits_on_user(), waits, "{reason}");
        }
    }

    #[test]
    fn item_stage_follows_the_status_and_the_go() {
        let mut go = item(1, "headwork", BacklogStatus::Backlog, None);
        go.go_at = Some(GO.to_owned());
        let table = [
            (
                item(1, "headwork", BacklogStatus::Backlog, None),
                Some("backlog"),
            ),
            (go.clone(), Some("todo")),
            (item(1, "headwork", blocked(), None), Some("needs_you")),
            (
                item(
                    1,
                    "headwork",
                    block_of(BlockReason::Event, ReturnTo::Backlog),
                    None,
                ),
                Some("on_hold"),
            ),
            (item(1, "headwork", BacklogStatus::InProgress, None), None),
            (item(1, "headwork", BacklogStatus::Done, None), None),
            (item(1, "headwork", BacklogStatus::Cancelled, None), None),
        ];
        for (card_item, want) in table {
            assert_eq!(item_stage(&card_item), want, "{:?}", card_item.draft.status);
        }
        go.draft.status = BacklogStatus::InProgress;
        assert_eq!(
            item_stage(&go),
            None,
            "the mark does not place an item in progress"
        );
    }

    #[test]
    fn a_backlog_item_with_a_go_is_to_do_and_one_without_is_no_card_and_opens_no_lane() {
        let mut go = item(1, "headwork", BacklogStatus::Backlog, None);
        go.go_at = Some(GO.to_owned());
        let plain = item(2, "headwork", BacklogStatus::Backlog, None);
        let board = board_marked(&[go, plain], &Marks::default());
        assert_eq!(column_ids(&board, "todo"), vec![1], "go");
        assert_eq!(column_of_id(&board, 2), None, "not go: no card");
        assert_eq!(label_of(&board, 1).as_deref(), Some("go"), "label");
        let idea = item(3, "other", BacklogStatus::Backlog, None);
        let board = board_marked(&[idea], &Marks::default());
        assert!(board.lanes.is_empty(), "an idea opens no lane");
        assert!(board.columns.iter().all(|column| column.cards.is_empty()));
    }

    #[test]
    fn a_planned_child_is_to_do_whether_or_not_it_has_a_go_and_says_what_it_waits_for() {
        let started = epic_with(9, BacklogStatus::InProgress);
        let mut free = with_parent(item(1, "headwork", BacklogStatus::Backlog, None), 9);
        free.go_at = Some(GO.to_owned());
        let mut after = with_parent(
            item(
                2,
                "headwork",
                block_of(BlockReason::Depends, ReturnTo::Backlog),
                None,
            ),
            9,
        );
        after.deps = vec![1];
        let board = board_marked(&[started, free, after], &Marks::default());
        assert_eq!(column_ids(&board, "todo"), vec![1, 2], "both planned");
        assert_eq!(label_of(&board, 1).as_deref(), Some("planned"), "free");
        assert_eq!(
            label_of(&board, 2).as_deref(),
            Some("waits for #1"),
            "after #1"
        );
    }

    #[test]
    fn to_do_lists_the_planned_children_before_the_items_with_a_go() {
        let started = epic_with(9, BacklogStatus::InProgress);
        let mut go = item(1, "headwork", BacklogStatus::Backlog, None);
        go.go_at = Some(GO.to_owned());
        let planned = with_parent(item(2, "headwork", BacklogStatus::Backlog, None), 9);
        let board = board_marked(&[started, go, planned], &Marks::default());
        assert_eq!(stage(&board, "todo"), vec![2, 1], "planned first");
    }

    #[test]
    fn in_progress_lists_working_then_queued_and_analyze_holds_the_analyzer_with_their_labels() {
        let analyzer = item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((101, TaskState::Working)),
        );
        let queued = item(
            2,
            "headwork",
            BacklogStatus::InProgress,
            Some((102, TaskState::Queued)),
        );
        let working = working_item(3);
        let mut waiting = task(102, TaskStatus::Queued);
        waiting.state = TaskState::Queued;
        let marks = Marks {
            analyzing: BTreeSet::from([1]),
            ..Marks::default()
        };
        let board = board_with(
            &[analyzer, queued, working],
            &[
                task(101, TaskStatus::Working),
                waiting,
                task(103, TaskStatus::Working),
            ],
            &marks,
        );
        assert_eq!(stage(&board, "in_progress"), vec![3, 2], "working, queued");
        assert_eq!(stage(&board, "analyze"), vec![1], "analyzing");
        assert_eq!(label_of(&board, 3).as_deref(), Some("working"));
        assert_eq!(label_of(&board, 2).as_deref(), Some("queued"));
        assert_eq!(label_of(&board, 1).as_deref(), Some("analyzing"));
    }

    #[test]
    fn in_progress_lists_merged_then_open_pull_requests_then_working_and_queued() {
        let analyzer = item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((101, TaskState::Working)),
        );
        let queued = item(
            2,
            "headwork",
            BacklogStatus::InProgress,
            Some((102, TaskState::Queued)),
        );
        let mut waiting = task(102, TaskStatus::Queued);
        waiting.state = TaskState::Queued;
        let marks = Marks {
            analyzing: BTreeSet::from([1]),
            ..Marks::default()
        };
        let board = board_with(
            &[
                analyzer,
                queued,
                working_item(3),
                working_item(4),
                working_item(5),
            ],
            &[
                task(101, TaskStatus::Working),
                waiting,
                task(103, TaskStatus::Working),
                task(104, TaskStatus::InReview),
                task(105, TaskStatus::Finished),
            ],
            &marks,
        );
        assert_eq!(
            stage(&board, "in_progress"),
            vec![5, 4, 3, 2],
            "merged, PR open, working, queued"
        );
        assert_eq!(stage(&board, "analyze"), vec![1], "analyzing");
        assert_eq!(label_of(&board, 5).as_deref(), Some("merged, closing"));
        assert_eq!(label_of(&board, 4).as_deref(), Some("PR open"));
    }

    #[test]
    fn analyze_holds_the_analyzers_then_the_head_of_the_runner_queue_with_their_chips() {
        let analyzer = item(
            1,
            "headwork",
            BacklogStatus::InProgress,
            Some((7, TaskState::Working)),
        );
        let next = item(2, "headwork", BacklogStatus::Backlog, None);
        let later = item(3, "headwork", BacklogStatus::Backlog, None);
        let mut with_go = item(4, "headwork", BacklogStatus::Backlog, None);
        with_go.go_at = Some(GO.to_owned());
        let marks = Marks {
            analyzing: BTreeSet::from([1]),
            analysis_queue: BTreeSet::from([2]),
            ..Marks::default()
        };
        let board = board_with(
            &[later, next, with_go, analyzer],
            &[task(7, TaskStatus::Working)],
            &marks,
        );
        assert_eq!(stage(&board, "analyze"), vec![1, 2], "analyzing, then next");
        assert_eq!(label_of(&board, 1).as_deref(), Some("analyzing"));
        assert_eq!(label_of(&board, 2).as_deref(), Some("next"));
        assert_eq!(column_of_id(&board, 3), None, "behind the head: no card");
        assert_eq!(column_of_id(&board, 4), Some("todo"), "a go: To Do");
        assert!(
            stage(&board, "in_progress").is_empty(),
            "no analyzer in progress"
        );
    }

    #[test]
    fn a_queued_idea_that_is_not_a_backlog_item_is_not_an_analyze_card() {
        let mut gone = item(2, "headwork", BacklogStatus::Done, None);
        gone.draft.done_on = Some(date("2026-11-27"));
        let marks = Marks {
            analysis_queue: BTreeSet::from([2]),
            ..Marks::default()
        };
        let board = board_with(&[gone], &[], &marks);
        assert_eq!(column_of_id(&board, 2), None);
    }

    #[test]
    fn a_backlog_epic_at_the_head_of_the_queue_is_an_analyze_card_and_one_with_a_go_starts_its_children()
     {
        let queued = epic_with(9, BacklogStatus::Backlog);
        let marks = Marks {
            analysis_queue: BTreeSet::from([9]),
            ..Marks::default()
        };
        let board = board_marked(&[queued], &marks);
        assert_eq!(column_ids(&board, "analyze"), vec![9], "the epic is next");
        let mut go_epic = epic_with(9, BacklogStatus::Backlog);
        go_epic.go_at = Some(GO.to_owned());
        let child = with_parent(item(1, "headwork", BacklogStatus::Backlog, None), 9);
        let board = board_marked(&[go_epic, child], &Marks::default());
        assert_eq!(
            column_of_id(&board, 1),
            Some("todo"),
            "planned under the go"
        );
    }

    #[test]
    fn on_hold_lists_stalled_tasks_then_blocked_items_and_paused_ones_stand_apart() {
        let paused = item(
            1,
            "headwork",
            block_of(BlockReason::Paused, ReturnTo::Backlog),
            None,
        );
        let event = item(
            2,
            "headwork",
            block_of(BlockReason::Event, ReturnTo::Backlog),
            None,
        );
        let parked = working_item(3);
        let orphan = item(4, "headwork", BacklogStatus::InProgress, None);
        let board = board_with(
            &[paused, event, parked, orphan],
            &[task(103, TaskStatus::Parked)],
            &Marks::default(),
        );
        assert_eq!(stage(&board, "on_hold"), vec![3, 4, 2], "stalled, blocked");
        assert_eq!(stage(&board, "paused"), vec![1], "paused");
        assert_eq!(label_of(&board, 3).as_deref(), Some("parked"));
        assert_eq!(label_of(&board, 4).as_deref(), Some("no task"));
        assert_eq!(label_of(&board, 1).as_deref(), Some("paused"));
    }

    #[test]
    fn a_lost_task_is_left_out_of_the_unlinked_ones_and_another_unlinked_task_stays() {
        let items = [working_item(1)];
        let marks = Marks {
            lost_tasks: BTreeSet::from([8]),
            ..Marks::default()
        };
        let board = board_with(
            &items,
            &[
                task(101, TaskStatus::Working),
                task(8, TaskStatus::Working),
                task(9, TaskStatus::Working),
            ],
            &marks,
        );
        let ids: Vec<i64> = board.unlinked.iter().map(|task| task.id).collect();
        assert_eq!(
            ids,
            vec![9],
            "the lost task has its card, the other has none"
        );
    }

    #[test]
    fn needs_you_cards_come_first_and_held_ones_last_after_them() {
        let plain = working_item(1);
        let mut held = working_item(2);
        held.draft.not_before = Some(date("2026-12-01"));
        let asking = working_item(3);
        let mut held_asking = working_item(4);
        held_asking.draft.not_before = Some(date("2026-12-01"));
        let board = board_with(
            &[plain, held, asking, held_asking],
            &[
                task(101, TaskStatus::Working),
                task(102, TaskStatus::Working),
                task(103, TaskStatus::NeedsYou),
                task(104, TaskStatus::NeedsYou),
            ],
            &Marks::default(),
        );
        assert_eq!(
            stage(&board, "in_progress"),
            vec![3, 4, 1, 2],
            "asking, then plain, then held"
        );
    }

    #[test]
    fn a_task_with_an_open_ask_stays_in_its_real_column_among_the_five() {
        let board = board_with(
            &[working_item(1)],
            &[task(101, TaskStatus::NeedsYou)],
            &Marks::default(),
        );
        assert_eq!(
            column_of_id(&board, 1),
            Some("in_progress"),
            "not in needs_you"
        );
        assert!(
            column_ids(&board, "needs_you").is_empty(),
            "the ask is a badge"
        );
    }
}
