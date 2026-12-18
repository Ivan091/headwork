//! The date by which each log-only rule and each shadow stage gets its verdict: raised to enforce or removed.
//!
//! Nothing watches without a deadline (decision 10 of #841). A rule whose [`RuleMode`] is `Log` and a [`TickStage`] that does
//! not act carry a [`Verdict`] in code; a new one gets a date at most [`MAX_DAYS_AHEAD`] days after it is introduced.

use serde::Serialize;

use crate::vocabulary::{RuleId, RuleMode};
use crate::watch::TickStage;

/// The most days a new log-only rule or shadow stage may wait for its verdict.
pub const MAX_DAYS_AHEAD: u32 = 14;

/// When a log-only rule or a shadow stage was introduced and when its verdict is due, as `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// The day it was introduced.
    pub introduced: &'static str,
    /// The day its verdict is due.
    pub by: &'static str,
}

impl Verdict {
    /// What every rule and stage that existed on 2026-12-18 got: one verdict day for the lot (#856).
    pub const EXISTING: Self = Self {
        introduced: "2026-12-18",
        by: "2027-01-08",
    };

    /// Whether the verdict is overdue on `today`, as `YYYY-MM-DD`.
    #[must_use]
    pub fn overdue(&self, today: &str) -> bool {
        today > self.by
    }

    /// Whether the date is a day [`MAX_DAYS_AHEAD`] or fewer after the introduction, or is the one date given to everything
    /// that existed when the rule of dates began.
    #[must_use]
    pub fn within_limit(&self) -> bool {
        if *self == Self::EXISTING {
            return true;
        }
        match (days(self.introduced), days(self.by)) {
            (Some(from), Some(to)) => to >= from && to - from <= i64::from(MAX_DAYS_AHEAD),
            _ => false,
        }
    }
}

fn days(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted = (month + 9) % 12;
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era)
}

impl RuleId {
    /// The verdict date of a rule that only logs; none for a rule that enforces.
    #[must_use]
    pub const fn verdict(self) -> Option<Verdict> {
        match self {
            Self::WorkerEditOutside
            | Self::WorkerDefaultBranch
            | Self::WorkerForcePush
            | Self::WorkerFable
            | Self::SubagentOpus
            | Self::WorkerLongJob
            | Self::ResetSoftMoving
            | Self::WorkerBacklogCli
            | Self::WorkerGitOutside
            | Self::AskPush
            | Self::StopWaitUnwatched
            | Self::ReviewerWrite
            | Self::ExploreWrite
            | Self::ExploreQuestionsUnasked
            | Self::ReviewUnstarted
            | Self::ReviewUnfinished
            | Self::MergeAskUnanswered
            | Self::MergeAutoDeletes
            | Self::MergeAutoComment => Some(Verdict::EXISTING),
            Self::AskOptionCount
            | Self::AskRecommendedFirst
            | Self::AskChangesOption
            | Self::AskReviewFile
            | Self::ProposalsUnstored
            | Self::WorkerGlobalSkill
            | Self::WorkerPushRepo
            | Self::WorkerReadOnly
            | Self::StopPlainQuestion
            | Self::UserOnly
            | Self::StopUnfinished
            | Self::StopReportedDone
            | Self::StopMergedNotDone
            | Self::WorkerAdmin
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
            | Self::PrCommentRaw => None,
        }
    }

    /// Whether the rule only logs, so it needs a verdict date.
    #[must_use]
    pub const fn logs_only(self) -> bool {
        matches!(self.mode(), RuleMode::Log)
    }
}

impl TickStage {
    /// Every stage.
    pub const ALL: &'static [Self] = &[
        Self::MergedGrace,
        Self::ReportedDone,
        Self::ClosingSession,
        Self::ReapStray,
        Self::RunawayKill,
        Self::StuckLadder,
        Self::Nudge,
        Self::QuietNudge,
        Self::DroppedClose,
        Self::SpawnTimeout,
        Self::ReviewWatch,
    ];

    /// The stage's name in reports.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MergedGrace => "merged-grace",
            Self::ReportedDone => "reported-done",
            Self::ClosingSession => "closing-session",
            Self::ReapStray => "reap-stray",
            Self::RunawayKill => "runaway-kill",
            Self::StuckLadder => "stuck-ladder",
            Self::Nudge => "nudge",
            Self::QuietNudge => "quiet-nudge",
            Self::DroppedClose => "dropped-close",
            Self::SpawnTimeout => "spawn-timeout",
            Self::ReviewWatch => "review-watch",
        }
    }

    /// The verdict date of a stage that only shadows; none for a stage that acts.
    #[must_use]
    pub const fn verdict(self) -> Option<Verdict> {
        match self {
            Self::ReapStray
            | Self::RunawayKill
            | Self::StuckLadder
            | Self::DroppedClose
            | Self::SpawnTimeout
            | Self::ReviewWatch => Some(Verdict::EXISTING),
            Self::MergedGrace
            | Self::ReportedDone
            | Self::ClosingSession
            | Self::Nudge
            | Self::QuietNudge => None,
        }
    }
}

/// One log-only rule or shadow stage and its verdict date, for the reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Deadline {
    /// `rule` or `stage`.
    pub kind: &'static str,
    /// The rule id or the stage name.
    pub name: String,
    /// The day its verdict is due.
    pub by: &'static str,
    /// Whether that day has passed.
    pub overdue: bool,
}

/// Every deadline, rules first then stages, with `overdue` judged on `today` (`YYYY-MM-DD`).
#[must_use]
pub fn deadlines(today: &str) -> Vec<Deadline> {
    let rules = RuleId::ALL.iter().filter_map(|rule| {
        rule.verdict().map(|verdict| Deadline {
            kind: "rule",
            name: rule.as_str().to_owned(),
            by: verdict.by,
            overdue: verdict.overdue(today),
        })
    });
    let stages = TickStage::ALL.iter().filter_map(|stage| {
        stage.verdict().map(|verdict| Deadline {
            kind: "stage",
            name: stage.name().to_owned(),
            by: verdict.by,
            overdue: verdict.overdue(today),
        })
    });
    rules.chain(stages).collect()
}
