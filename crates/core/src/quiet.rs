//! The one table of a quiet worker: every cause, its group, its times, its line, and the step that is due.
//!
//! Pure: the caller reads the clocks and the screen and asks [`next_step`] what to do (`docs/decisions/
//! 2026-12-24-quiet-worker-table.md`).

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::vocabulary::{MergeMode, ReviewState, TaskState};
use crate::wake::{NoWake, StalledPart};
use crate::{ChecksState, Mergeable};

/// Seconds a stall the worker can act on stands before the one line is typed.
pub const LINE_AFTER_S: u64 = 20 * 60;

/// Seconds a stall the worker can act on stands before the user is told and its place is freed.
pub const ASK_AFTER_S: u64 = 40 * 60;

/// Seconds a session that waits stands before the user is told.
pub const WAIT_ASK_AFTER_S: u64 = 6 * 3600;

/// Seconds after the user was told before the same stall is told again.
pub const TELL_AGAIN_S: u64 = 6 * 3600;

/// Seconds of quiet up to which a stall seen for the first time keeps its true age.
///
/// A stall found later (the tick was off,
/// the machine slept, a standing task got a cause to act on) counts from [`LINE_AFTER_S`], so its line still comes before
/// its push.
pub const SEEN_LATE_S: u64 = 30 * 60;

/// The start of the lines typed for a stall with nothing pending or an open pull request.
pub const QUIET_LINE_PREFIX: &str = "headwork: you stopped with nothing running and no ask open:";

/// A review as the quiet session sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewView {
    /// The review's id.
    pub id: i64,
    /// Where it is.
    pub state: ReviewState,
    /// Whether a reviewer part was ever started.
    pub has_part: bool,
    /// Whether the quiet session is the reviewer part, not the implementing lead.
    pub as_reviewer: bool,
}

/// Where the session of a loop that was not released stands between its cycles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopTurn {
    /// The next cycle may start.
    Next,
    /// The cycle with this number never ended.
    Open(u32),
    /// Something holds the next cycle: the pause, the machine, a limit, a stop, an open pull request or a block.
    Held,
}

/// What the tick knows about a quiet session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StuckFacts {
    /// An open ask of the task or of its review part: its id and how long it has waited.
    pub open_ask: Option<(i64, u64)>,
    /// The task has a running job of its own.
    pub own_job: bool,
    /// The session has a background task or a shell of its own that runs.
    pub background_wait: bool,
    /// The task has a part that will wake it (`crate::wake`).
    pub live_part: bool,
    /// The task has open parts, none of which will wake it: the one to name.
    pub stalled_part: Option<StalledPart>,
    /// The newest review the task leads, or the open review it is the reviewer part of.
    pub review: Option<ReviewView>,
    /// A recorded pull request of the task that was merged.
    pub merged_pr: Option<i64>,
    /// The name of the task whose pull request this task still waits to be merged.
    pub waits_on: Option<String>,
    /// A job of the task that ended while the session sat quiet: its id and whether it failed.
    pub ended_job: Option<(i64, bool)>,
    /// The name of the task this task depended on, when its pull request merged while the session sat quiet.
    pub merged_dependency: Option<String>,
    /// The number of a recorded pull request of the task that is open.
    pub open_pr: Option<i64>,
    /// How the checks of that open pull request stood when the tick last looked.
    pub open_pr_checks: Option<ChecksState>,
    /// Whether that open pull request merged cleanly when the tick last looked.
    pub open_pr_mergeable: Option<Mergeable>,
    /// Set only for the session of a loop: its merged pull requests end cycles, not the task.
    pub loop_turn: Option<LoopTurn>,
}

/// Why a session sits quiet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StuckCause {
    /// An open ask waits on the user.
    OpenAsk {
        /// The ask.
        ask: i64,
        /// Seconds it has waited.
        waiting_s: u64,
    },
    /// The task's own job runs.
    OwnJob,
    /// A background task or shell of the session runs.
    BackgroundWait,
    /// A part of the task will wake it.
    LivePart,
    /// The task has open parts and none will wake it.
    PartQuiet(StalledPart),
    /// The reviewer part waits on its lead.
    ReviewerWaitsOnLead(i64),
    /// A review is under way.
    ReviewRunning(i64),
    /// A review was requested and never started.
    ReviewNeverStarted(i64),
    /// A review delivered findings that the lead has not answered.
    ReviewFindingsWait(i64),
    /// A review finished.
    ReviewFinished(i64),
    /// A review failed.
    ReviewFailed(i64),
    /// A pull request merged.
    PrMerged(i64),
    /// A job of the task ended while the session sat quiet.
    JobEnded {
        /// The job.
        job: i64,
        /// Whether it failed.
        failed: bool,
    },
    /// The task waits on another task's pull request.
    DependencyPr(String),
    /// The pull request of the task this task depended on merged while the session sat quiet.
    DependencyMerged(String),
    /// A pull request of the task is open and conflicts with its base.
    PrConflicting(i64),
    /// A pull request of the task is open and has failing checks.
    PrChecksFailing(i64),
    /// A pull request of the task is open: its checks and review run.
    PrOpen(i64),
    /// The loop's next cycle may start.
    NextCycle,
    /// The loop's cycle with this number is still open and nothing runs.
    CycleOpen(u32),
    /// Nothing pending explains it.
    NothingPending,
}

impl StuckCause {
    /// The word of [`Self::PartQuiet`].
    pub const PART_QUIET: &'static str = "part-quiet";

    /// Picks the cause in order: an open ask, a job or background wait, a review the task must act on, parts that will not
    /// wake it, the review under way, a part that will, the pull request, a job that ended, a dependency that merged, a
    /// dependency still waited on.
    #[must_use]
    pub fn of(facts: &StuckFacts) -> Self {
        if let Some((ask, waiting_s)) = facts.open_ask {
            return Self::OpenAsk { ask, waiting_s };
        }
        if facts.own_job {
            return Self::OwnJob;
        }
        if facts.background_wait {
            return Self::BackgroundWait;
        }
        let settled = if facts.loop_turn.is_some() {
            facts.open_pr.is_none()
        } else {
            facts.merged_pr.is_some()
        };
        let review = facts
            .review
            .and_then(|review| Self::of_review(review, settled));
        let waiting = matches!(
            review,
            Some(Self::ReviewRunning(_) | Self::ReviewerWaitsOnLead(_))
        );
        if !waiting && let Some(cause) = review.clone() {
            return cause;
        }
        if let Some(part) = &facts.stalled_part {
            return Self::PartQuiet(part.clone());
        }
        if let Some(cause) = review {
            return cause;
        }
        if facts.live_part {
            return Self::LivePart;
        }
        if let Some(number) = facts.merged_pr
            && facts.loop_turn.is_none()
        {
            return Self::PrMerged(number);
        }
        if let Some((job, failed)) = facts.ended_job {
            return Self::JobEnded { job, failed };
        }
        if let Some(name) = &facts.merged_dependency {
            return Self::DependencyMerged(name.clone());
        }
        if let Some(name) = &facts.waits_on {
            return Self::DependencyPr(name.clone());
        }
        if let Some(number) = facts.open_pr {
            if facts.open_pr_mergeable == Some(Mergeable::Conflicting) {
                return Self::PrConflicting(number);
            }
            if facts.open_pr_checks == Some(ChecksState::Failing) {
                return Self::PrChecksFailing(number);
            }
            if let Some(LoopTurn::Open(n)) = facts.loop_turn {
                return Self::CycleOpen(n);
            }
            return Self::PrOpen(number);
        }
        match facts.loop_turn {
            Some(LoopTurn::Next) => Self::NextCycle,
            Some(LoopTurn::Open(n)) => Self::CycleOpen(n),
            Some(LoopTurn::Held) | None => Self::NothingPending,
        }
    }

    fn of_review(review: ReviewView, merged: bool) -> Option<Self> {
        let id = review.id;
        if review.as_reviewer {
            return (review.state == ReviewState::Delivered)
                .then_some(Self::ReviewerWaitsOnLead(id));
        }
        match review.state {
            ReviewState::Requested if !review.has_part => Some(Self::ReviewNeverStarted(id)),
            ReviewState::Requested
            | ReviewState::Running
            | ReviewState::Rechecking
            | ReviewState::Asking => Some(Self::ReviewRunning(id)),
            ReviewState::Delivered => Some(Self::ReviewFindingsWait(id)),
            ReviewState::Done => (!merged).then_some(Self::ReviewFinished(id)),
            ReviewState::Failed => (!merged).then_some(Self::ReviewFailed(id)),
            ReviewState::Cancelled => None,
        }
    }

    /// A short word for the cause.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::OpenAsk { .. } => "open-ask",
            Self::OwnJob => "own-job",
            Self::BackgroundWait => "background-wait",
            Self::LivePart => "live-part",
            Self::PartQuiet(_) => Self::PART_QUIET,
            Self::ReviewerWaitsOnLead(_) => "reviewer-waits",
            Self::ReviewRunning(_) => "review-running",
            Self::ReviewNeverStarted(_) => "review-never-started",
            Self::ReviewFindingsWait(_) => "review-findings",
            Self::ReviewFinished(_) => "review-finished",
            Self::ReviewFailed(_) => "review-failed",
            Self::PrMerged(_) => "pr-merged",
            Self::JobEnded { .. } => "job-ended",
            Self::DependencyPr(_) => "dependency-pr",
            Self::DependencyMerged(_) => "dependency-merged",
            Self::PrConflicting(_) => "pr-conflicting",
            Self::PrChecksFailing(_) => "pr-checks-failing",
            Self::PrOpen(_) => "pr-open",
            Self::NextCycle => "next-cycle",
            Self::CycleOpen(_) => "cycle-open",
            Self::NothingPending => "nothing-pending",
        }
    }

    /// One cause of every kind, in the order of the table.
    #[must_use]
    pub const fn rows() -> [Self; 21] {
        let name = String::new;
        [
            Self::NothingPending,
            Self::NextCycle,
            Self::CycleOpen(0),
            Self::PrOpen(0),
            Self::PrConflicting(0),
            Self::PrChecksFailing(0),
            Self::PrMerged(0),
            Self::ReviewNeverStarted(0),
            Self::ReviewFindingsWait(0),
            Self::ReviewFinished(0),
            Self::ReviewFailed(0),
            Self::JobEnded {
                job: 0,
                failed: false,
            },
            Self::DependencyMerged(name()),
            Self::DependencyPr(name()),
            Self::PartQuiet(StalledPart {
                name: name(),
                why: NoWake::Quiet,
            }),
            Self::OpenAsk {
                ask: 0,
                waiting_s: 0,
            },
            Self::OwnJob,
            Self::BackgroundWait,
            Self::LivePart,
            Self::ReviewRunning(0),
            Self::ReviewerWaitsOnLead(0),
        ]
    }

    /// Whether the worker can act on the cause or something will wake it.
    #[must_use]
    pub const fn group(&self) -> Group {
        match self {
            Self::NothingPending
            | Self::NextCycle
            | Self::CycleOpen(_)
            | Self::PrOpen(_)
            | Self::PrConflicting(_)
            | Self::PrChecksFailing(_)
            | Self::PrMerged(_)
            | Self::ReviewNeverStarted(_)
            | Self::ReviewFindingsWait(_)
            | Self::ReviewFinished(_)
            | Self::ReviewFailed(_)
            | Self::JobEnded { .. }
            | Self::DependencyMerged(_)
            | Self::DependencyPr(_)
            | Self::PartQuiet(_) => Group::Act,
            Self::OpenAsk { .. }
            | Self::OwnJob
            | Self::BackgroundWait
            | Self::LivePart
            | Self::ReviewRunning(_)
            | Self::ReviewerWaitsOnLead(_) => Group::Wait,
        }
    }

    /// The cause's group, except that a review result waits while a part will wake the lead: reporting and closing would
    /// be wrong with that part at work.
    #[must_use]
    pub const fn group_beside(&self, live_part: bool) -> Group {
        if live_part && self.is_review_result() {
            Group::Wait
        } else {
            self.group()
        }
    }

    /// Whether the user is told of the stall here: an open ask has its own reminder, and a job's end wakes its session.
    #[must_use]
    pub const fn told(&self) -> bool {
        !matches!(self, Self::OpenAsk { .. } | Self::OwnJob)
    }

    /// Whether the cause is only that the session is quiet, with nothing pending or an open pull request.
    const fn quiet_without_work(&self) -> bool {
        matches!(self, Self::NothingPending | Self::PrOpen(_))
    }

    const fn is_review_result(&self) -> bool {
        matches!(
            self,
            Self::ReviewFindingsWait(_) | Self::ReviewFinished(_) | Self::ReviewFailed(_)
        )
    }

    /// Whether a task that is `keep` or not is left alone for the cause: a standing session idles by design.
    #[must_use]
    pub const fn left_to_stand(&self, keep: bool) -> bool {
        keep && self.quiet_without_work()
    }

    /// The line's text with its placeholders, none for a cause that only waits.
    const fn template(&self, keep: bool, merge: MergeMode) -> Option<&'static str> {
        Some(match self {
            Self::NothingPending => {
                "you stopped with nothing running and no ask open: carry on, ask with AskUserQuestion, or call done"
            }
            Self::NextCycle => {
                "start the next cycle of your loop: pick one change and call loop_cycle with action start"
            }
            Self::CycleOpen(_) => {
                "cycle {n} of your loop is still open: carry on, and call loop_cycle with action end when it is over"
            }
            Self::PrOpen(_) => match merge {
                MergeMode::Auto => {
                    "you stopped with nothing running and no ask open: PR #{n} is open, so once no review is open run \
                     headwork wait --checks {n} --merge in the background, or the project's deliver script"
                }
                MergeMode::Ask => {
                    "you stopped with nothing running and no ask open: PR #{n} is open, so wait for headwork wait \
                     --checks {n} in the background, then ask with the Merge header"
                }
            },
            Self::PrConflicting(_) => {
                "PR #{n} conflicts with its base: rebase onto the default branch (git fetch, git rebase) and push with \
                 --force-with-lease"
            }
            Self::PrChecksFailing(_) => {
                "PR #{n} has failing checks: read them with gh pr checks, fix and push"
            }
            Self::PrMerged(_) if keep => "PR #{n} merged: store its report, write a recap and wait",
            Self::PrMerged(_) => "PR #{n} merged: report and call done",
            Self::ReviewNeverStarted(_) => {
                "review {id} was requested and never started: start it with review_start, or ask the user to end it \
                 (headwork review end {id} --note why)"
            }
            Self::ReviewFindingsWait(_) => {
                "your reviewer waits on your answers to review {id}: fix or dispute the findings, then call review_resolve"
            }
            Self::ReviewFinished(_) if keep => "review {id} finished: read its result and carry on",
            Self::ReviewFinished(_) => {
                "review {id} finished: read its result, then report and call done"
            }
            Self::ReviewFailed(_) => {
                "review {id} failed and was cancelled: request a new review with review_start, or report without one"
            }
            Self::JobEnded { .. } => {
                "job {id} ended ({how}): read its log with job_status and carry on"
            }
            Self::DependencyMerged(_) => {
                "{name} merged: rebase onto the default branch (git fetch, git rebase) and push with --force-with-lease"
            }
            Self::DependencyPr(_) => {
                "you wait on the pull request of {name}: run headwork wait --task {name} --merged in the background, or \
                 call item_block with reason event and then done with outcome partial"
            }
            Self::PartQuiet(_) => "{part}",
            Self::OpenAsk { .. }
            | Self::OwnJob
            | Self::BackgroundWait
            | Self::LivePart
            | Self::ReviewRunning(_)
            | Self::ReviewerWaitsOnLead(_) => return None,
        })
    }

    /// The line typed into the pane of a quiet worker, none for a cause that only waits. `keep` and `merge` are the
    /// task's.
    #[must_use]
    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "the braces are the placeholders of the line templates"
    )]
    pub fn line(&self, keep: bool, merge: MergeMode) -> Option<String> {
        let template = self.template(keep, merge)?;
        let text = match self {
            Self::PrOpen(number)
            | Self::PrConflicting(number)
            | Self::PrChecksFailing(number)
            | Self::PrMerged(number) => template.replace("{n}", &number.to_string()),
            Self::CycleOpen(n) => template.replace("{n}", &n.to_string()),
            Self::ReviewNeverStarted(id)
            | Self::ReviewFindingsWait(id)
            | Self::ReviewFinished(id)
            | Self::ReviewFailed(id) => template.replace("{id}", &id.to_string()),
            Self::JobEnded { job, failed } => template
                .replace("{id}", &job.to_string())
                .replace("{how}", if *failed { "failed" } else { "done" }),
            Self::DependencyMerged(name) | Self::DependencyPr(name) => {
                template.replace("{name}", name)
            }
            Self::PartQuiet(part) => template.replace("{part}", &part.to_string()),
            Self::OpenAsk { .. }
            | Self::OwnJob
            | Self::BackgroundWait
            | Self::LivePart
            | Self::ReviewRunning(_)
            | Self::ReviewerWaitsOnLead(_)
            | Self::NextCycle
            | Self::NothingPending => template.to_owned(),
        };
        Some(format!("headwork: {text}."))
    }
}

/// Who ends a stall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// The worker can act.
    Act,
    /// Something running, or the user, will wake the worker.
    Wait,
}

/// The step that is due for a quiet worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Type the cause's line into the pane.
    Nudge,
    /// Tell the user for the first time in this stall.
    AskUser,
    /// Tell the user again.
    TellAgain,
}

/// What the caller knows about one stall of one quiet worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts the caller observed, none of them a state of another"
)]
pub struct QuietWorker<'a> {
    /// Why it sits quiet.
    pub cause: &'a StuckCause,
    /// Seconds since the stall began.
    pub stalled_s: u64,
    /// The line was typed in this stall.
    pub line_typed: bool,
    /// Seconds since the user was last told in this stall.
    pub told_ago_s: Option<u64>,
    /// The pane shows a prompt that can take a line.
    pub can_type: bool,
    /// The task's state.
    pub state: TaskState,
    /// The task is a standing one.
    pub keep: bool,
    /// The task is a part of another.
    pub part: bool,
    /// The task has a part that will wake it.
    pub live_part: bool,
}

impl QuietWorker<'_> {
    const fn group(&self) -> Group {
        self.cause.group_beside(self.live_part)
    }
}

/// One stall of one session, as the detail of its `stuck` finding keeps it. Times are seconds since the Unix epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stall {
    /// When the stall began.
    pub since_s: u64,
    /// The event of the session's last real move, read before its clock: a newer one ends the stall.
    pub last_move: i64,
    /// Since when the session waits on something that will wake it; none while the worker can act.
    #[serde(default)]
    pub waits_since_s: Option<u64>,
    /// When the line was typed.
    #[serde(default)]
    pub line_at_s: Option<u64>,
    /// When the user was last told.
    #[serde(default)]
    pub told_at_s: Option<u64>,
}

impl Stall {
    /// A stall seen for the first time in a session quiet for `idle_s` seconds.
    #[must_use]
    pub const fn first_seen(
        now_s: u64,
        idle_s: u64,
        last_move: i64,
        group: Group,
        line_at_s: Option<u64>,
    ) -> Self {
        let age = if idle_s <= SEEN_LATE_S {
            idle_s
        } else {
            LINE_AFTER_S
        };
        let since_s = now_s.saturating_sub(age);
        Self {
            since_s,
            last_move,
            waits_since_s: match group {
                Group::Wait => Some(since_s),
                Group::Act => None,
            },
            line_at_s,
            told_at_s: None,
        }
    }

    /// Notes the cause's group on one more look. A worker that waited for [`LINE_AFTER_S`] or longer and can act now gets
    /// a new clock, line and push; a shorter wait, such as a shell that ran for a moment, changes nothing.
    pub fn observe(&mut self, now_s: u64, group: Group) {
        match group {
            Group::Wait => {
                self.waits_since_s.get_or_insert(now_s);
            }
            Group::Act => {
                if let Some(since) = self.waits_since_s.take()
                    && now_s.saturating_sub(since) >= LINE_AFTER_S
                {
                    self.since_s = now_s;
                    self.line_at_s = None;
                    self.told_at_s = None;
                }
            }
        }
    }

    /// Seconds the stall has lasted.
    #[must_use]
    pub const fn age_s(&self, now_s: u64) -> u64 {
        now_s.saturating_sub(self.since_s)
    }

    /// Seconds since the user was last told of it.
    #[must_use]
    pub fn told_ago_s(&self, now_s: u64) -> Option<u64> {
        self.told_at_s.map(|at| now_s.saturating_sub(at))
    }
}

/// Whether a prompt is a line headwork typed into the session, whichever stage typed it.
#[must_use]
pub fn is_headwork_line(prompt: &str) -> bool {
    prompt.trim_start().starts_with("headwork: ")
}

/// Whether a prompt is only a terminal's reply to a query, not typed by the user.
///
/// Such as the Primary Device Attributes answer `[?61;6;7;21;22;23;24;28;32;42c` (its `ESC` often lost on the way), a
/// cursor position report or a focus event.
#[must_use]
pub fn is_terminal_reply(prompt: &str) -> bool {
    let text = prompt.trim().trim_start_matches('\u{1b}');
    let Some(body) = text.strip_prefix('[') else {
        return false;
    };
    let Some(final_byte) = body.chars().last() else {
        return false;
    };
    let params = body
        .strip_suffix(final_byte)
        .unwrap_or_default()
        .trim_start_matches(['?', '>', '=']);
    let numeric = params.chars().all(|c| c.is_ascii_digit() || c == ';');
    match final_byte {
        'c' => numeric,
        'R' | 'n' => numeric && !params.is_empty(),
        'I' | 'O' => params.is_empty(),
        _ => false,
    }
}

/// The step due for a quiet worker, if any.
///
/// The user is told before a line that is also due, and whether or not the line could be typed. Lines go only to tasks
/// that are `working` or `in_review`, and to a `merged` loop whose next or open cycle waits; the user also hears of a
/// `merged` one and of one whose `closing` hangs. A part gets no line for a stall with nothing pending or an open pull request.
#[must_use]
pub fn next_step(worker: &QuietWorker<'_>) -> Option<Step> {
    let cause = worker.cause;
    let watched = matches!(
        worker.state,
        TaskState::Working | TaskState::InReview | TaskState::Merged | TaskState::Closing
    );
    if !watched || !cause.told() || cause.left_to_stand(worker.keep) {
        return None;
    }
    let group = worker.group();
    let ask_after = match group {
        Group::Act => ASK_AFTER_S,
        Group::Wait => WAIT_ASK_AFTER_S,
    };
    match worker.told_ago_s {
        None if worker.stalled_s >= ask_after => return Some(Step::AskUser),
        Some(ago) if ago >= TELL_AGAIN_S => return Some(Step::TellAgain),
        None | Some(_) => {}
    }
    let line = group == Group::Act
        && !worker.line_typed
        && worker.can_type
        && worker.stalled_s >= LINE_AFTER_S
        && (matches!(worker.state, TaskState::Working | TaskState::InReview)
            || worker.state == TaskState::Merged
                && matches!(cause, StuckCause::NextCycle | StuckCause::CycleOpen(_)))
        && !(worker.part && cause.quiet_without_work());
    line.then_some(Step::Nudge)
}

/// Whether the task gives up its place in the In progress column: the worker can act, nothing runs, the stall is as old
/// as the first push and the task is not a standing one.
#[must_use]
pub const fn frees_place(
    cause: &StuckCause,
    stalled_s: u64,
    runs_nothing: bool,
    keep: bool,
) -> bool {
    !keep && runs_nothing && stalled_s >= ASK_AFTER_S && matches!(cause.group(), Group::Act)
}

/// The table as Markdown, one row per cause.
#[must_use]
pub fn markdown() -> String {
    let mut out = "| Cause | Group | Told | Line |\n|---|---|---|---|\n".to_owned();
    for cause in StuckCause::rows() {
        let group = match cause.group() {
            Group::Act => "act",
            Group::Wait => "wait",
        };
        let mut told = match (cause.group(), cause.told()) {
            (_, false) => "not here".to_owned(),
            (Group::Act, true) => format!(
                "line {} min, push {} min, again {} h",
                LINE_AFTER_S / 60,
                ASK_AFTER_S / 60,
                TELL_AGAIN_S / 3600
            ),
            (Group::Wait, true) => format!(
                "push {} h, again {} h",
                WAIT_ASK_AFTER_S / 3600,
                TELL_AGAIN_S / 3600
            ),
        };
        if cause.left_to_stand(true) {
            told.push_str("; never for a keep task; no line for a part");
        }
        if cause.is_review_result() {
            told.push_str("; waits while a live part works");
        }
        let auto = cause.template(false, MergeMode::Auto);
        let ask = cause.template(false, MergeMode::Ask);
        let kept = cause.template(true, MergeMode::Ask);
        let mut line = match (auto, ask) {
            (Some(auto), Some(ask)) if auto != ask => {
                format!("merge auto: {auto}<br>merge ask: {ask}")
            }
            (Some(auto), _) => auto.to_owned(),
            (None, _) => "none".to_owned(),
        };
        if let Some(kept) = kept.filter(|kept| Some(*kept) != ask) {
            let _infallible = write!(line, "<br>keep task: {kept}");
        }
        let _infallible = writeln!(out, "| {} | {group} | {told} | {line} |", cause.word());
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const HOUR: u64 = 3600;

    fn worker(cause: &StuckCause) -> QuietWorker<'_> {
        QuietWorker {
            cause,
            stalled_s: 0,
            line_typed: false,
            told_ago_s: None,
            can_type: true,
            state: TaskState::Working,
            keep: false,
            part: false,
            live_part: false,
        }
    }

    fn steps(cause: &StuckCause, times: &[u64]) -> Vec<Option<Step>> {
        let mut line_typed = false;
        let mut told_at = None;
        times
            .iter()
            .map(|&stalled_s| {
                let step = next_step(&QuietWorker {
                    stalled_s,
                    line_typed,
                    told_ago_s: told_at.map(|at| stalled_s - at),
                    ..worker(cause)
                });
                match step {
                    Some(Step::Nudge) => line_typed = true,
                    Some(Step::AskUser | Step::TellAgain) => told_at = Some(stalled_s),
                    None => {}
                }
                step
            })
            .collect()
    }

    #[test]
    fn every_cause_takes_the_steps_of_its_group() {
        let times = [
            0,
            20 * 60,
            40 * 60,
            6 * HOUR,
            6 * HOUR + 40 * 60,
            12 * HOUR + 40 * 60,
        ];
        let act = [
            None,
            Some(Step::Nudge),
            Some(Step::AskUser),
            None,
            Some(Step::TellAgain),
            Some(Step::TellAgain),
        ];
        let waited = [
            None,
            None,
            None,
            Some(Step::AskUser),
            None,
            Some(Step::TellAgain),
        ];
        for cause in StuckCause::rows() {
            let want = match (cause.group(), cause.told()) {
                (_, false) => [None; 6],
                (Group::Act, true) => act,
                (Group::Wait, true) => waited,
            };
            assert_eq!(steps(&cause, &times), want, "{}", cause.word());
        }
    }

    #[test]
    fn nothing_is_due_a_second_before_its_time() {
        for cause in StuckCause::rows() {
            let at = |stalled_s, line_typed| {
                next_step(&QuietWorker {
                    stalled_s,
                    line_typed,
                    ..worker(&cause)
                })
            };
            let word = cause.word();
            assert_eq!(at(LINE_AFTER_S - 1, false), None, "{word}");
            assert_eq!(at(ASK_AFTER_S - 1, true), None, "{word}");
            assert_eq!(
                at(WAIT_ASK_AFTER_S - 1, true),
                at(ASK_AFTER_S, true),
                "{word}"
            );
        }
    }

    #[test]
    fn a_line_that_could_not_be_typed_is_typed_after_the_push() {
        let cause = StuckCause::PrMerged(1);
        let step = next_step(&QuietWorker {
            stalled_s: ASK_AFTER_S + 60,
            told_ago_s: Some(60),
            ..worker(&cause)
        });
        assert_eq!(step, Some(Step::Nudge));
    }

    #[test]
    fn a_review_result_waits_while_a_part_will_wake_the_lead() {
        for cause in StuckCause::rows() {
            let at = |stalled_s| {
                next_step(&QuietWorker {
                    stalled_s,
                    live_part: true,
                    ..worker(&cause)
                })
            };
            let word = cause.word();
            if matches!(
                word,
                "review-findings" | "review-finished" | "review-failed"
            ) {
                assert_eq!(at(ASK_AFTER_S), None, "{word}");
                assert_eq!(at(WAIT_ASK_AFTER_S), Some(Step::AskUser), "{word}");
            } else if cause.group() == Group::Act {
                assert_eq!(at(ASK_AFTER_S), Some(Step::AskUser), "{word}");
            }
        }
    }

    #[test]
    fn the_rows_name_every_cause_once_in_the_two_groups_decided() {
        let words = |group| {
            StuckCause::rows()
                .iter()
                .filter(|cause| cause.group() == group)
                .map(StuckCause::word)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(Group::Act),
            [
                "nothing-pending",
                "next-cycle",
                "cycle-open",
                "pr-open",
                "pr-conflicting",
                "pr-checks-failing",
                "pr-merged",
                "review-never-started",
                "review-findings",
                "review-finished",
                "review-failed",
                "job-ended",
                "dependency-merged",
                "dependency-pr",
                "part-quiet",
            ],
            "act"
        );
        assert_eq!(
            words(Group::Wait),
            [
                "open-ask",
                "own-job",
                "background-wait",
                "live-part",
                "review-running",
                "reviewer-waits",
            ],
            "wait"
        );
    }

    #[test]
    fn every_cause_the_worker_can_act_on_has_a_line_and_no_other_does() {
        for cause in StuckCause::rows() {
            for (keep, merge) in [
                (false, MergeMode::Auto),
                (false, MergeMode::Ask),
                (true, MergeMode::Auto),
                (true, MergeMode::Ask),
            ] {
                let line = cause.line(keep, merge);
                assert_eq!(
                    line.is_some(),
                    cause.group() == Group::Act,
                    "{}",
                    cause.word()
                );
                assert!(
                    line.is_none_or(|line| line.starts_with("headwork: ") && !line.contains('{')),
                    "{}",
                    cause.word()
                );
            }
        }
    }

    #[test]
    fn an_open_pull_request_is_merged_or_asked_about_by_the_merge_mode() {
        let cause = StuckCause::PrOpen(12);
        for (merge, want) in [
            (MergeMode::Auto, "headwork wait --checks 12 --merge"),
            (MergeMode::Ask, "Merge header"),
        ] {
            let line = cause.line(false, merge);
            assert!(
                line.as_deref()
                    .is_some_and(|line| line.starts_with(QUIET_LINE_PREFIX) && line.contains(want)),
                "{line:?}"
            );
        }
    }

    #[test]
    fn a_standing_task_is_left_alone_only_for_nothing_pending_and_an_open_pull_request() {
        for cause in StuckCause::rows() {
            let alone = matches!(cause, StuckCause::NothingPending | StuckCause::PrOpen(_));
            assert_eq!(cause.left_to_stand(true), alone, "{}", cause.word());
            assert!(!cause.left_to_stand(false), "{}", cause.word());
            let step = next_step(&QuietWorker {
                stalled_s: ASK_AFTER_S,
                keep: true,
                ..worker(&cause)
            });
            assert_eq!(
                step.is_some(),
                !alone && cause.group() == Group::Act,
                "{}",
                cause.word()
            );
            assert!(
                !frees_place(&cause, u64::MAX, true, true),
                "{}",
                cause.word()
            );
        }
    }

    #[test]
    fn a_place_is_freed_at_the_push_when_nothing_runs() {
        for cause in StuckCause::rows() {
            let acts = cause.group() == Group::Act;
            assert_eq!(
                frees_place(&cause, ASK_AFTER_S, true, false),
                acts,
                "{}",
                cause.word()
            );
            assert!(
                !frees_place(&cause, ASK_AFTER_S - 1, true, false),
                "{}",
                cause.word()
            );
            assert!(
                !frees_place(&cause, ASK_AFTER_S, false, false),
                "{}",
                cause.word()
            );
        }
    }

    #[test]
    fn a_part_gets_no_line_for_a_quiet_cause_but_the_push_still_comes() {
        for cause in [StuckCause::NothingPending, StuckCause::PrOpen(1)] {
            let part = |stalled_s| {
                next_step(&QuietWorker {
                    stalled_s,
                    part: true,
                    ..worker(&cause)
                })
            };
            assert_eq!(part(LINE_AFTER_S), None, "{}", cause.word());
            assert_eq!(part(ASK_AFTER_S), Some(Step::AskUser), "{}", cause.word());
        }
        let failing = StuckCause::PrChecksFailing(1);
        let step = next_step(&QuietWorker {
            stalled_s: LINE_AFTER_S,
            part: true,
            ..worker(&failing)
        });
        assert_eq!(step, Some(Step::Nudge), "another cause is typed to a part");
    }

    #[test]
    fn lines_go_only_to_working_and_in_review_tasks() {
        let cause = StuckCause::PrMerged(1);
        for &state in TaskState::ALL {
            let at = |stalled_s| {
                next_step(&QuietWorker {
                    stalled_s,
                    state,
                    ..worker(&cause)
                })
            };
            let typed = matches!(state, TaskState::Working | TaskState::InReview);
            let told = typed || matches!(state, TaskState::Merged | TaskState::Closing);
            assert_eq!(at(LINE_AFTER_S), typed.then_some(Step::Nudge), "{state}");
            assert_eq!(at(ASK_AFTER_S), told.then_some(Step::AskUser), "{state}");
        }
    }

    #[test]
    fn a_loop_turn_names_the_cause_when_nothing_else_does() {
        for (turn, cause) in [
            (LoopTurn::Next, StuckCause::NextCycle),
            (LoopTurn::Open(3), StuckCause::CycleOpen(3)),
            (LoopTurn::Held, StuckCause::NothingPending),
        ] {
            let facts = StuckFacts {
                loop_turn: Some(turn),
                ..StuckFacts::default()
            };
            assert_eq!(StuckCause::of(&facts), cause, "{turn:?}");
            let merged = StuckFacts {
                merged_pr: Some(4),
                ..facts.clone()
            };
            assert_eq!(StuckCause::of(&merged), cause, "{turn:?} after a merge");
            let open = StuckFacts {
                open_pr: Some(9),
                ..facts
            };
            let expected = match turn {
                LoopTurn::Open(n) => StuckCause::CycleOpen(n),
                LoopTurn::Next | LoopTurn::Held => StuckCause::PrOpen(9),
            };
            assert_eq!(StuckCause::of(&open), expected, "{turn:?} with an open PR");
        }
        let plain = StuckFacts {
            merged_pr: Some(4),
            ..StuckFacts::default()
        };
        assert_eq!(StuckCause::of(&plain), StuckCause::PrMerged(4));
    }

    #[test]
    fn an_earlier_merge_settles_no_review_of_a_loop() {
        let done = StuckFacts {
            review: Some(ReviewView {
                id: 7,
                state: ReviewState::Done,
                has_part: true,
                as_reviewer: false,
            }),
            loop_turn: Some(LoopTurn::Next),
            ..StuckFacts::default()
        };
        let open = StuckFacts {
            merged_pr: Some(4),
            open_pr: Some(9),
            loop_turn: Some(LoopTurn::Open(2)),
            ..done
        };
        assert_eq!(StuckCause::of(&open), StuckCause::ReviewFinished(7));
        let merged = StuckFacts {
            open_pr: None,
            ..open
        };
        assert_eq!(
            StuckCause::of(&merged),
            StuckCause::CycleOpen(2),
            "its pull request merged"
        );
    }

    #[test]
    fn a_merged_task_is_typed_only_the_two_loop_lines() {
        for cause in StuckCause::rows() {
            let step = next_step(&QuietWorker {
                stalled_s: LINE_AFTER_S,
                state: TaskState::Merged,
                keep: true,
                ..worker(&cause)
            });
            let loops = matches!(cause, StuckCause::NextCycle | StuckCause::CycleOpen(_));
            assert_eq!(step, loops.then_some(Step::Nudge), "{}", cause.word());
        }
    }

    #[test]
    fn the_markdown_table_has_a_row_per_cause() {
        let table = markdown();
        assert_eq!(
            table.lines().count(),
            StuckCause::rows().len() + 2,
            "{table}"
        );
        assert!(
            table.contains(
                "| pr-open | act | line 20 min, push 40 min, again 6 h; never for a keep task"
            ),
            "{table}"
        );
        assert!(table.contains("<br>keep task: PR #{n} merged"), "{table}");
        assert!(
            table.contains("| own-job | wait | not here | none |"),
            "{table}"
        );
    }

    #[test]
    fn terminal_replies_are_told_from_typed_text() {
        let table: &[(&str, bool)] = &[
            ("[?61;6;7;21;22;23;24;28;32;42c", true),
            ("\u{1b}[?61;6;7;21;22;23;24;28;32;42c\n", true),
            ("[>0;10;1c", true),
            ("[12;40R", true),
            ("[I", true),
            ("[c", true),
            ("fix the c", false),
            ("[ ] todo c", false),
            ("[?abc", false),
            ("[", false),
            ("", false),
            ("[1;2x", false),
            ("[O", true),
            ("[R", false),
            ("[n", false),
            ("[?61;6c tail", false),
        ];
        for (text, expected) in table {
            assert_eq!(is_terminal_reply(text), *expected, "{text:?}");
        }
    }

    #[test]
    fn a_headwork_line_is_told_from_typed_text() {
        assert!(is_headwork_line(
            "headwork: review 4 finished: read its result."
        ));
        assert!(!is_headwork_line("fix the headwork: config"));
    }

    #[test]
    fn a_stall_found_late_still_gets_its_line_before_its_push() {
        let now = 1_000_000;
        for (idle, age) in [
            (LINE_AFTER_S, LINE_AFTER_S),
            (SEEN_LATE_S, SEEN_LATE_S),
            (SEEN_LATE_S + 1, LINE_AFTER_S),
            (9 * HOUR, LINE_AFTER_S),
        ] {
            let stall = Stall::first_seen(now, idle, 7, Group::Act, None);
            assert_eq!(stall.age_s(now), age, "quiet for {idle}");
            assert_eq!(stall.waits_since_s, None, "acts");
        }
    }

    #[test]
    fn a_long_wait_that_ends_starts_a_new_clock_and_a_short_one_does_not() {
        let typed = Stall {
            line_at_s: Some(10),
            told_at_s: Some(20),
            ..Stall::first_seen(LINE_AFTER_S, LINE_AFTER_S, 7, Group::Act, None)
        };
        for (waited, fresh) in [(LINE_AFTER_S - 1, false), (LINE_AFTER_S, true)] {
            let mut stall = typed.clone();
            stall.observe(5000, Group::Wait);
            stall.observe(5000 + waited - 1, Group::Wait);
            stall.observe(5000 + waited, Group::Act);
            if fresh {
                assert_eq!(stall.age_s(5000 + waited), 0, "a new clock");
                assert_eq!((stall.line_at_s, stall.told_at_s), (None, None));
            } else {
                assert_eq!(stall, typed, "the same stall");
            }
        }
        let mut waited = Stall::first_seen(9000, LINE_AFTER_S, 7, Group::Wait, None);
        waited.observe(9001, Group::Act);
        assert_eq!(waited.age_s(9001), 0, "it waited since the stall began");
    }

    #[test]
    fn the_docs_show_this_table() {
        let docs = include_str!("../../../docs/quiet-workers.md").replace("\r\n", "\n");
        assert!(
            docs.contains(&markdown()),
            "docs/quiet-workers.md must hold this table:\n{}",
            markdown()
        );
    }

    proptest! {
        #[test]
        fn a_stall_gets_at_most_one_line_and_one_first_push(
            row in 0..19_usize,
            ticks in prop::collection::vec((1..2 * HOUR, any::<bool>()), 1..60),
            never_types in any::<bool>(),
            keep in any::<bool>(),
            part in any::<bool>(),
            live_part in any::<bool>(),
        ) {
            let rows = StuckCause::rows();
            let cause = &rows[row];
            let (mut now, mut told_at, mut lines, mut asks) = (0, None, 0, 0);
            for (wait, can_type) in ticks {
                now += wait;
                let step = next_step(&QuietWorker {
                    stalled_s: now,
                    line_typed: lines > 0,
                    told_ago_s: told_at.map(|at| now - at),
                    can_type: can_type && !never_types,
                    keep,
                    part,
                    live_part,
                    ..worker(cause)
                });
                match step {
                    Some(Step::Nudge) => {
                        prop_assert!(now >= LINE_AFTER_S);
                        lines += 1;
                    }
                    Some(Step::AskUser) => {
                        asks += 1;
                        told_at = Some(now);
                    }
                    Some(Step::TellAgain) => {
                        prop_assert!(told_at.is_some_and(|at| now - at >= TELL_AGAIN_S));
                        told_at = Some(now);
                    }
                    None => {}
                }
                let due = cause.told()
                    && !cause.left_to_stand(keep)
                    && now >= match (QuietWorker { live_part, ..worker(cause) }).group() {
                        Group::Act => ASK_AFTER_S,
                        Group::Wait => WAIT_ASK_AFTER_S,
                    };
                prop_assert_eq!(asks, i32::from(due));
                prop_assert!(lines <= 1);
                prop_assert!(!never_types || lines == 0);
            }
        }
    }
}
