//! Quiet gaps of worker sessions: the measurement behind `headwork usage --stalls`.
//!
//! A stall is a stretch of at least [`MIN_GAP_S`] between a worker session's last activity and the prompt that ended it,
//! on an open task, with no ask open, no `headwork wait`, no background work and no running job in it. Each stall names
//! what let the stop through, as the Stop gate saw it, and what ended it. The functions are pure: the store hands over
//! the events and intervals of each session.

use std::fmt;

use serde::Serialize;

use crate::vocabulary::TaskState;

/// The shortest quiet gap that counts, in seconds.
pub const MIN_GAP_S: i64 = 1800;

/// How long after the user's last prompt the user still counted as present, in seconds.
pub const USER_PRESENT_S: i64 = 300;

/// A prompt, by who sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromptKind {
    /// The user typed it.
    User,
    /// A background task or agent finished.
    Notification,
    /// A monitor event or the end of work a keyed start already accounts for: it ends no background work of its own.
    Monitor,
    /// A pull request comment headwork delivered.
    PrComment,
    /// Another session sent it.
    CrossSession,
    /// A line headwork typed.
    Headwork,
}

impl PromptKind {
    /// The word printed for what ended a stall.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::User => "user prompt",
            Self::Notification => "notification",
            Self::Monitor => "monitor event",
            Self::PrComment => "pr comment",
            Self::CrossSession => "other session",
            Self::Headwork => "headwork line",
        }
    }
}

/// One thing a session did that the gap is measured between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    /// A prompt arrived.
    Prompt(PromptKind),
    /// A tool ran; whether it started background work.
    Tool {
        /// The tool started background work.
        background: bool,
    },
    /// The worker reported; whether the status was `blocked` or `done`.
    Report {
        /// The status was `blocked` or `done`.
        closing: bool,
    },
    /// An ask was opened.
    AskOpened,
    /// An ask was answered.
    AskAnswered,
}

/// An activity and when it happened, in seconds since the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Activity {
    /// When.
    pub at: i64,
    /// What.
    pub kind: ActivityKind,
}

/// A stretch of time in seconds since the epoch; an open end is `i64::MAX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// First second.
    pub start: i64,
    /// Last second.
    pub end: i64,
}

impl Span {
    const fn touches(self, from: i64, to: i64) -> bool {
        self.start <= to && self.end > from
    }
}

/// What one worker session did, with what held its task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTrace {
    /// The task's name.
    pub task: String,
    /// The session id.
    pub session: String,
    /// Every transition of the task into a state, oldest first.
    pub states: Vec<(i64, TaskState)>,
    /// The session's activity, oldest first.
    pub activity: Vec<Activity>,
    /// When asks of the task stood open.
    pub asks: Vec<Span>,
    /// When `headwork wait` ran for the session.
    pub waits: Vec<Span>,
    /// When jobs of the task ran.
    pub jobs: Vec<Span>,
    /// When background work with an id ran: from its start to the notification, stop or session end that ended it.
    pub background: Vec<Span>,
    /// When a report was stored on the task's ticket.
    pub reports: Vec<i64>,
}

/// What let the worker stop, as the Stop gate saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LetThrough {
    /// The user had typed within [`USER_PRESENT_S`].
    UserPresent,
    /// An ask was answered earlier in the turn.
    AskedAnswered,
    /// The worker reported `blocked` or `done` in the turn.
    Reported,
    /// The task was merged, where only a log rule fired.
    Merged,
    /// The task was in review, where only a log rule fired.
    InReview,
    /// None of these.
    Other,
}

impl LetThrough {
    /// Every value, in print order.
    pub const ALL: [Self; 6] = [
        Self::UserPresent,
        Self::InReview,
        Self::AskedAnswered,
        Self::Reported,
        Self::Merged,
        Self::Other,
    ];

    /// The word printed.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::UserPresent => "user_present",
            Self::AskedAnswered => "asked-answered",
            Self::Reported => "report blocked/done",
            Self::Merged => "merged, log only",
            Self::InReview => "in_review, log only",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for LetThrough {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

/// One quiet gap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stall {
    /// The task.
    pub task: String,
    /// The session.
    pub session: String,
    /// When the session last did something, seconds since the epoch.
    pub from: i64,
    /// When the prompt that ended the gap arrived.
    pub to: i64,
    /// The task's state when the gap began.
    pub state: Option<TaskState>,
    /// What let the stop through.
    pub let_through: LetThrough,
    /// What ended the gap.
    pub ended_by: PromptKind,
}

impl Stall {
    /// The gap's length in seconds.
    #[must_use]
    pub const fn seconds(&self) -> i64 {
        self.to - self.from
    }
}

fn state_at(states: &[(i64, TaskState)], at: i64) -> Option<TaskState> {
    states
        .iter()
        .take_while(|(when, _)| *when <= at)
        .last()
        .map(|(_, state)| *state)
}

fn turn_start(before: &[Activity]) -> usize {
    before
        .iter()
        .rposition(|a| {
            matches!(
                a.kind,
                ActivityKind::Prompt(PromptKind::User | PromptKind::CrossSession)
            )
        })
        .map_or(0, |index| index + 1)
}

fn let_through(
    trace: &SessionTrace,
    before: &[Activity],
    gap_start: i64,
) -> (LetThrough, Option<TaskState>) {
    let state = state_at(&trace.states, gap_start);
    let last_user = before
        .iter()
        .rposition(|a| a.kind == ActivityKind::Prompt(PromptKind::User));
    let user_present =
        last_user.is_some_and(|index| gap_start - before[index].at <= USER_PRESENT_S);
    let first = turn_start(before);
    let turn = &before[first..];
    let turn_from = if first == 0 {
        i64::MIN
    } else {
        before[first - 1].at
    };
    let asked = turn
        .iter()
        .any(|a| matches!(a.kind, ActivityKind::AskOpened | ActivityKind::AskAnswered));
    let reported = turn
        .iter()
        .any(|a| a.kind == ActivityKind::Report { closing: true })
        || trace
            .reports
            .iter()
            .any(|at| *at >= turn_from && *at <= gap_start);
    let why = if user_present {
        LetThrough::UserPresent
    } else if asked {
        LetThrough::AskedAnswered
    } else if reported {
        LetThrough::Reported
    } else if state == Some(TaskState::Merged) {
        LetThrough::Merged
    } else if state == Some(TaskState::InReview) {
        LetThrough::InReview
    } else {
        LetThrough::Other
    };
    (why, state)
}

fn background_pending(trace: &SessionTrace, before: &[Activity], gap_start: i64) -> bool {
    if trace
        .background
        .iter()
        .any(|span| span.start <= gap_start && span.end > gap_start)
    {
        return true;
    }
    let mut pending: i64 = 0;
    for activity in &before[turn_start(before)..] {
        match activity.kind {
            ActivityKind::Tool { background: true } => pending += 1,
            ActivityKind::Prompt(PromptKind::Notification) => pending -= 1,
            ActivityKind::Prompt(_)
            | ActivityKind::Tool { background: false }
            | ActivityKind::Report { .. }
            | ActivityKind::AskOpened
            | ActivityKind::AskAnswered => {}
        }
    }
    pending > 0
}

/// The quiet gaps of one session whose ending prompt arrived in `[from, to)`, oldest first.
#[must_use]
pub fn stalls_of(trace: &SessionTrace, from: i64, to: i64) -> Vec<Stall> {
    let mut found = Vec::new();
    for index in 1..trace.activity.len() {
        let (last, next) = (trace.activity[index - 1], trace.activity[index]);
        let ActivityKind::Prompt(ended_by) = next.kind else {
            continue;
        };
        if next.at - last.at < MIN_GAP_S || next.at < from || next.at >= to {
            continue;
        }
        let held = [&trace.asks, &trace.waits, &trace.jobs]
            .iter()
            .any(|spans| spans.iter().any(|span| span.touches(last.at, next.at)));
        let before = &trace.activity[..index];
        if held || background_pending(trace, before, last.at) {
            continue;
        }
        let (why, state) = let_through(trace, before, last.at);
        found.push(Stall {
            task: trace.task.clone(),
            session: trace.session.clone(),
            from: last.at,
            to: next.at,
            state,
            let_through: why,
            ended_by,
        });
    }
    found
}

/// A day and time in UTC, `2026-12-17 02:50`, for seconds since the epoch.
#[must_use]
pub fn stamp(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let rest = epoch.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;

    fn at(at: i64, kind: ActivityKind) -> Activity {
        Activity { at, kind }
    }

    fn user(at_s: i64) -> Activity {
        at(at_s, ActivityKind::Prompt(PromptKind::User))
    }

    fn tool(at_s: i64, background: bool) -> Activity {
        at(at_s, ActivityKind::Tool { background })
    }

    fn trace(activity: Vec<Activity>) -> SessionTrace {
        SessionTrace {
            task: "demo-sand".to_owned(),
            session: "s1".to_owned(),
            states: vec![(0, TaskState::Working)],
            activity,
            asks: Vec::new(),
            waits: Vec::new(),
            jobs: Vec::new(),
            background: Vec::new(),
            reports: Vec::new(),
        }
    }

    fn only(trace: &SessionTrace) -> Stall {
        let found = stalls_of(trace, 0, i64::MAX);
        assert_eq!(found.len(), 1, "{found:?}");
        found[0].clone()
    }

    #[test]
    fn a_gap_under_thirty_minutes_is_no_stall() {
        let t = trace(vec![user(0), tool(60, false), user(60 + MIN_GAP_S - 1)]);
        assert_eq!(stalls_of(&t, 0, i64::MAX).len(), 0);
    }

    #[test]
    fn the_user_just_present_let_the_stop_through() {
        let t = trace(vec![user(0), tool(100, false), user(100 + 2 * H)]);
        let stall = only(&t);
        assert_eq!(stall.let_through, LetThrough::UserPresent);
        assert_eq!(stall.seconds(), 2 * H);
        assert_eq!(stall.ended_by, PromptKind::User);
    }

    #[test]
    fn an_answered_ask_a_report_and_the_state_are_told_apart() {
        let work = tool(10_000, false);
        let asked = trace(vec![
            user(0),
            at(5000, ActivityKind::AskAnswered),
            work,
            user(10_000 + H),
        ]);
        assert_eq!(only(&asked).let_through, LetThrough::AskedAnswered);
        let reported = trace(vec![
            user(0),
            at(5000, ActivityKind::Report { closing: true }),
            work,
            user(10_000 + H),
        ]);
        assert_eq!(only(&reported).let_through, LetThrough::Reported);
        let mut review = trace(vec![user(0), work, user(10_000 + H)]);
        review.states.push((9000, TaskState::InReview));
        assert_eq!(only(&review).let_through, LetThrough::InReview);
        review.states.push((9500, TaskState::Merged));
        assert_eq!(only(&review).let_through, LetThrough::Merged);
        let plain = trace(vec![user(0), work, user(10_000 + H)]);
        assert_eq!(only(&plain).let_through, LetThrough::Other);
    }

    #[test]
    fn an_ask_a_wait_a_job_or_background_work_is_no_stall() {
        let base = vec![user(0), tool(100, false), user(100 + 2 * H)];
        for held in 0..3 {
            let mut t = trace(base.clone());
            let span = vec![Span {
                start: 50,
                end: i64::MAX,
            }];
            match held {
                0 => t.asks = span,
                1 => t.waits = span,
                _ => t.jobs = span,
            }
            assert_eq!(stalls_of(&t, 0, i64::MAX).len(), 0, "held {held}");
        }
        let background = trace(vec![user(0), tool(100, true), user(100 + 2 * H)]);
        assert_eq!(
            stalls_of(&background, 0, i64::MAX).len(),
            0,
            "no notification came"
        );
        let finished = trace(vec![
            user(0),
            tool(100, true),
            at(200, ActivityKind::Prompt(PromptKind::Notification)),
            user(200 + 2 * H),
        ]);
        assert_eq!(
            stalls_of(&finished, 0, i64::MAX).len(),
            1,
            "the notification closed it"
        );
    }

    #[test]
    fn only_gaps_that_ended_in_the_window_count() {
        let t = trace(vec![user(0), tool(100, false), user(100 + 2 * H)]);
        assert_eq!(stalls_of(&t, 100 + 3 * H, i64::MAX).len(), 0);
        assert_eq!(stalls_of(&t, 0, 100 + 2 * H + 1).len(), 1);
        assert_eq!(stalls_of(&t, 0, 100 + 2 * H).len(), 0);
    }

    #[test]
    fn a_stamp_reads_the_utc_time() {
        assert_eq!(stamp(0), "1970-01-01 00:00");
        assert_eq!(stamp(1_797_475_786), "2026-12-17 02:49");
    }

    #[test]
    fn an_unanswered_ask_and_a_stored_report_let_the_stop_through_as_the_gate_counts_them() {
        let mut asked = trace(vec![
            user(0),
            at(1000, ActivityKind::AskOpened),
            user(1000 + 4 * H),
        ]);
        asked.states = vec![(0, TaskState::Working)];
        assert_eq!(only(&asked).let_through, LetThrough::AskedAnswered);
        let mut reported = trace(vec![user(0), tool(1000, false), user(1000 + 4 * H)]);
        reported.reports = vec![500];
        assert_eq!(only(&reported).let_through, LetThrough::Reported);
    }

    #[test]
    fn a_headwork_line_does_not_start_a_turn_and_keyed_background_work_holds_the_gap() {
        let mut headwork = trace(vec![
            user(0),
            at(1000, ActivityKind::Report { closing: true }),
            at(1020, ActivityKind::Prompt(PromptKind::Headwork)),
            user(1020 + 4 * H),
        ]);
        headwork.states = vec![(0, TaskState::Working)];
        assert_eq!(only(&headwork).let_through, LetThrough::Reported);
        let mut keyed = trace(vec![user(0), tool(60, false), user(60 + 4 * H)]);
        keyed.background = vec![Span {
            start: 30,
            end: 60 + 5 * H,
        }];
        assert_eq!(
            stalls_of(&keyed, 0, i64::MAX).len(),
            0,
            "held by the keyed start"
        );
        let mut monitor = trace(vec![
            user(0),
            tool(10, true),
            at(20, ActivityKind::Prompt(PromptKind::Monitor)),
            user(20 + 4 * H),
        ]);
        monitor.states = vec![(0, TaskState::Working)];
        assert_eq!(
            stalls_of(&monitor, 0, i64::MAX).len(),
            0,
            "a monitor event ends no start"
        );
        let mut early = trace(vec![
            user(0),
            at(1000, ActivityKind::Prompt(PromptKind::Notification)),
            tool(1010, true),
            user(1010 + 4 * H),
        ]);
        early.states = vec![(0, TaskState::Working)];
        assert_eq!(
            stalls_of(&early, 0, i64::MAX).len(),
            1,
            "started 1, finished 1: the gate holds nothing"
        );
    }
}
