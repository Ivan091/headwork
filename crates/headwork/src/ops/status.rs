//! `status`: one line per top-level task, rolled up from its parts (`docs/leads.md`, section 4).
//!
//! The words are `working`, `needs you`, `in review <PR URLs>`, `finished`, `failed` and the rest of [`TaskStatus`].
//! It is what the user is told unless asked for more. The roll-up itself is [`headwork_core::status`].

use std::fmt::Write as _;

use anyhow::Result;
use headwork_core::gate::GateClass;
use headwork_core::review::Level;
use headwork_core::usage::{UsageConfig, short_count};
use headwork_core::{CloseMode, StatusFacts, TaskShape, TaskState, TaskStatus};
use headwork_store::{Board, BoardTask, ByModel, Store, Task};
use serde::Serialize;

/// One top-level task's status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusLine {
    /// The task's name.
    pub task: String,
    /// The task's id.
    pub task_id: i64,
    /// The project the task belongs to.
    pub project: String,
    /// The task's model.
    pub model: String,
    /// The task's effort as shown, `?` when none is stored.
    pub effort: String,
    /// How many parts the task has.
    pub parts: u32,
    /// The task's own lifecycle state.
    pub state: TaskState,
    /// When the task last changed.
    pub updated_at: String,
    /// The rolled-up status.
    pub status: TaskStatus,
    /// The open pull requests of the task and its parts.
    pub prs: Vec<String>,
    /// The checks and conflicts the tick stored for those pull requests.
    pub pr_badges: Vec<headwork_core::kanban::PrBadge>,
    /// The parts that wait on the user.
    pub asking_parts: Vec<String>,
    /// For a queued task, the dependency that is gone (name and state): it never merges.
    pub dead_dependency: Option<String>,
    /// The line as it is told.
    pub line: String,
    /// The tokens the task and its parts spent (`docs/usage.md`).
    pub tokens: u64,
    /// Their estimate at API list prices.
    pub estimate: Option<String>,
    /// The tick findings that stand on the task and its parts, as `rule (open age)`.
    pub findings: Vec<String>,
    /// The review running on the task, if one is open.
    pub review: Option<StatusReview>,
    /// The fresh tokens (input, cache writes, output) every review of the task spent, its reviewer leads and their
    /// subagents; 0 when none spent any.
    pub review_tokens: u64,
    /// Whether the task's lead asks the user before it closes.
    pub close: CloseMode,
    /// The level of the review planned for the task: 1 light, 2 standard, 3 strict; none when no review is planned.
    pub review_plan: Option<u8>,
    /// The gate class a live waiter of the task or one of its parts waits for a slot of.
    pub waiting_for: Option<GateClass>,
    /// Whether the task's session only waits on the user: a dialog ask, or the idle mark in working, review or merged.
    pub waits: bool,
    /// Whether the task is a standing session.
    pub keep: bool,
    /// Where its improvement loop stands, when it is a loop that still runs.
    #[serde(rename = "loop", skip_serializing_if = "Option::is_none")]
    pub loop_row: Option<headwork_store::LoopRow>,
    /// Seconds since the task was queued.
    pub age_s: u64,
}

/// The open review of a task, as `status --json` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusReview {
    /// The level: 1 light, 2 standard, 3 strict.
    pub level: u8,
    /// The flow's name.
    pub flow: String,
    /// The round, from 1.
    pub round: u8,
    /// The review's state word (`requested`, `running`, `delivered`, `rechecking`, `asking`).
    pub state: String,
    /// The user's focus; empty when none.
    pub focus: String,
    /// Findings waiting on the implementing lead.
    pub findings_awaiting_lead: u32,
}

impl StatusReview {
    /// The words the status line ends with: `review requested (level N)` until the review starts, then `in review (level
    /// N)`; `spent` review tokens, when any, join the level as `(level N, X review tokens)`.
    #[must_use]
    pub fn suffix(&self, spent: u64) -> String {
        let words = if self.state == "requested" {
            "review requested"
        } else {
            "in review"
        };
        if spent == 0 {
            format!("{words} (level {})", self.level)
        } else {
            format!(
                "{words} (level {}, {} review tokens)",
                self.level,
                short_count(spent)
            )
        }
    }
}

/// The status of every top-level task on the board: not closed ones, or all with `all`.
///
/// # Errors
///
/// Returns the store's failure.
pub fn status(store: &Store, all: bool, prices: &UsageConfig) -> Result<Vec<StatusLine>> {
    lines(store, &store.board(all)?, prices)
}

/// [`status`] with the gate waits: `(task id, class)` of each live waiter, as `gate::waiting_tasks` reads them.
///
/// # Errors
///
/// Returns the store's failure.
pub fn status_waiting(
    store: &Store,
    all: bool,
    prices: &UsageConfig,
    waiting: &[(i64, GateClass)],
) -> Result<Vec<StatusLine>> {
    lines_waiting(store, &store.board(all)?, prices, waiting)
}

/// The status lines of a board's tasks. A part rolls up into its lead; a part whose lead is not on the board gets a
/// line of its own, so nothing open hides.
///
/// # Errors
///
/// Returns the store's failure.
pub fn lines(store: &Store, board: &Board, prices: &UsageConfig) -> Result<Vec<StatusLine>> {
    lines_waiting(store, board, prices, &[])
}

/// [`lines`] with the gate waits: a task whose own or whose part's waiter is live ends its line with `waiting for
/// cpu`.
///
/// # Errors
///
/// Returns the store's failure.
pub fn lines_waiting(
    store: &Store,
    board: &Board,
    prices: &UsageConfig,
    waiting: &[(i64, GateClass)],
) -> Result<Vec<StatusLine>> {
    let shown = |entry: &BoardTask| match entry.task.shape {
        TaskShape::Part { parent } => board.tasks.iter().all(|other| other.task.id != parent),
        TaskShape::Lead | TaskShape::Plain => true,
    };
    let waiting_tasks = store.waiting_task_ids()?;
    let mut out = Vec::new();
    for top in board.tasks.iter().filter(|entry| shown(entry)) {
        let parts: Vec<&BoardTask> = board
            .tasks
            .iter()
            .filter(|entry| entry.task.shape.parent() == Some(top.task.id))
            .collect();
        let part_facts = parts
            .iter()
            .map(|part| facts(store, part))
            .collect::<Result<Vec<_>>>()?;
        let status = headwork_core::status(facts(store, top)?, &part_facts);
        let pr_badges = pr_badges(top, &parts);
        let prs: Vec<String> = pr_badges.iter().map(|badge| badge.url.clone()).collect();
        let asking_parts = asking(&parts, &part_facts);
        let task = top.task.name.to_string();
        let line = match status {
            TaskStatus::InReview if !prs.is_empty() => {
                format!("{task}: in review {}", prs.join(" "))
            }
            TaskStatus::NeedsYou if !asking_parts.is_empty() => {
                format!("{task}: needs you (in {})", asking_parts.join(", "))
            }
            TaskStatus::Queued
            | TaskStatus::Working
            | TaskStatus::NeedsYou
            | TaskStatus::InReview
            | TaskStatus::Finished
            | TaskStatus::Failed
            | TaskStatus::Interrupted
            | TaskStatus::Parked
            | TaskStatus::Dropped => format!("{task}: {status}"),
        };
        let dead_dependency = top.dead_dependency.clone();
        let line = match &dead_dependency {
            Some(gone) if status == TaskStatus::Queued => {
                format!("{line} (waits on {gone}, which never merges: drop or re-point it)")
            }
            Some(_) | None => line,
        };
        let review = review(store, top)?;
        let review_tokens = store.review_tokens(top.task.id)?;
        let line = match (&review, review_tokens) {
            (Some(review), spent) => format!("{line}, {}", review.suffix(spent)),
            (None, 0) => line,
            (None, spent) => format!("{line}, reviews {} tokens", short_count(spent)),
        };
        let line = format!("{line}{}", flag_tags(&top.task));
        let waiting_for = waited_class(top, &parts, waiting);
        let line = waiting_for.map_or_else(
            || line.clone(),
            |class| format!("{line} \u{b7} waiting for {class}"),
        );
        let findings = open_findings(board, top, &parts);
        let line = if findings.is_empty() {
            line
        } else {
            format!("{line} · open findings: {}", findings.join(", "))
        };
        out.push(StatusLine {
            task,
            task_id: top.task.id.0,
            project: top.task.name.project().to_string(),
            model: top.task.model.to_string(),
            effort: top.task.effort_label(),
            parts: u32::try_from(parts.len()).unwrap_or(u32::MAX),
            state: top.task.state,
            updated_at: top.task.updated_at.clone(),
            status,
            prs,
            pr_badges,
            asking_parts,
            dead_dependency,
            line,
            tokens: top.tokens,
            estimate: estimate(prices, &top.models),
            findings,
            review,
            review_tokens,
            close: top.task.close,
            review_plan: top.task.review_plan.map(Level::number),
            waiting_for,
            waits: waiting_tasks.contains(&top.task.id.0),
            keep: top.task.keep,
            age_s: top.age_s,
            loop_row: top.loop_row.clone(),
        });
    }
    out.sort_by_key(|line| line.keep);
    Ok(out)
}

/// The gate class a live waiter of the task or one of its parts waits for.
fn waited_class(
    top: &BoardTask,
    parts: &[&BoardTask],
    waiting: &[(i64, GateClass)],
) -> Option<GateClass> {
    std::iter::once(top)
        .chain(parts.iter().copied())
        .find_map(|entry| {
            waiting
                .iter()
                .find(|(id, _)| *id == entry.task.id.0)
                .map(|(_, class)| *class)
        })
}

fn asking(parts: &[&BoardTask], facts: &[StatusFacts]) -> Vec<String> {
    parts
        .iter()
        .zip(facts)
        .filter(|(_, facts)| {
            !matches!(facts.state, TaskState::Closing | TaskState::Closed)
                && (facts.asking || facts.state == TaskState::NeedsUser)
        })
        .map(|(part, _)| part.task.name.to_string())
        .collect()
}

fn open_findings(board: &Board, top: &BoardTask, parts: &[&BoardTask]) -> Vec<String> {
    let ids: Vec<_> = std::iter::once(top)
        .chain(parts.iter().copied())
        .map(|entry| entry.task.id)
        .collect();
    board
        .findings
        .iter()
        .filter(|finding| finding.task_id.is_some_and(|id| ids.contains(&id)))
        .map(|finding| {
            format!(
                "{} (open {})",
                finding.rule,
                headwork_core::digest::age(finding.open_s)
            )
        })
        .collect()
}

/// The tags a task's flags add to its line: ` · silent` and ` · review N planned`.
#[must_use]
pub fn flag_tags(task: &Task) -> String {
    let mut tags = String::new();
    if task.close == CloseMode::Silent {
        tags.push_str(" · silent");
    }
    if let Some(level) = task.review_plan {
        let _ = write!(tags, " · review {} planned", level.number());
    }
    tags
}

fn review(store: &Store, entry: &BoardTask) -> Result<Option<StatusReview>> {
    let Some(row) = store.open_review(entry.task.id)? else {
        return Ok(None);
    };
    let counts = store.finding_counts(&row)?;
    Ok(Some(StatusReview {
        level: row.level.number(),
        flow: row.flow,
        round: row.round,
        state: row.state.to_string(),
        focus: row.focus,
        findings_awaiting_lead: counts.awaiting_lead,
    }))
}

fn facts(store: &Store, entry: &BoardTask) -> Result<StatusFacts> {
    Ok(StatusFacts {
        state: entry.task.state,
        asking: !entry.asks.is_empty(),
        dropped: entry.task.state == TaskState::Closed && store.was_dropped(entry.task.id)?,
    })
}

/// A task's estimate as printed, when the task spent tokens.
#[must_use]
pub fn estimate(prices: &UsageConfig, models: &ByModel) -> Option<String> {
    if models.is_empty() {
        return None;
    }
    Some(
        prices
            .estimate(
                models
                    .iter()
                    .map(|(model, tokens)| (model.as_str(), tokens)),
            )
            .to_string(),
    )
}

fn pr_badges(top: &BoardTask, parts: &[&BoardTask]) -> Vec<headwork_core::kanban::PrBadge> {
    std::iter::once(top)
        .chain(parts.iter().copied())
        .filter_map(|entry| entry.pr.as_ref())
        .filter(|pr| pr.state == "open")
        .map(|pr| headwork_core::kanban::PrBadge {
            url: pr.url.clone(),
            checks: pr.checks.unwrap_or(headwork_core::ChecksState::None),
            mergeable: pr.mergeable.unwrap_or(headwork_core::Mergeable::Unknown),
        })
        .collect()
}
