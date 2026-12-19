//! The tick's decisions (design section 3.4), as pure functions over the facts it gathers: disk levels, runaway
//! output, stuck sessions, spawn timeouts, ask reminders and the merged grace.

use crate::config::WatchConfig;
use crate::vocabulary::{FindingId, TaskState};

const GIB: u64 = 1024 * 1024 * 1024;

/// The thresholds of `[watch]`, in the units the checks use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Free bytes below which the user is warned.
    pub disk_warn: u64,
    /// Free bytes below which the queue pauses.
    pub disk_stop: u64,
    /// Bytes of growth per minute that count as runaway output.
    pub growth: u64,
    /// A single file of this many bytes counts as runaway output.
    pub file: u64,
    /// Seconds without a hook event before a session may be stuck.
    pub stuck_after: u64,
    /// Seconds a `merged` session may sit idle before it stops counting toward the In progress limit; `None` never frees it.
    pub idle_free_merged: Option<u64>,
    /// Seconds an `in_review` session may sit idle before it stops counting toward the In progress limit; `None` never frees it.
    pub idle_free_review: Option<u64>,
    /// Seconds a `working` session may sit quiet with nothing pending before the task is parked as a backlog item; `None` never parks it.
    pub idle_park_working: Option<u64>,
    /// Seconds a spawning task may take to report `SessionStart`.
    pub spawn_timeout: u64,
    /// Seconds an ask may wait before each reminder.
    pub ask_remind: u64,
    /// Seconds a merged task lingers before it starts closing.
    pub merged_grace: u64,
    /// Seconds a task may stay open after its pull request merged before `merged-idle` names it.
    pub merged_idle: u64,
    /// Seconds a closing task may keep processes alive before the tick ends them.
    pub closing_grace: u64,
}

/// Seconds a standing finding of this kind stays silent before the user is told again; `None` tells it once.
#[must_use]
pub fn retell_after(watch: &WatchConfig, rule: FindingId) -> Option<u64> {
    let hours = watch
        .retell_after_h_by_rule
        .get(&rule)
        .copied()
        .unwrap_or(watch.retell_after_h);
    (hours > 0).then(|| u64::from(hours) * 3600)
}

/// Whether `live` sessions are more than the `[watch] many_sessions` limit; 0 turns the finding off.
#[must_use]
pub fn many_sessions(live: usize, limit: u32) -> bool {
    limit > 0 && usize::try_from(limit).is_ok_and(|limit| live > limit)
}

/// Whether a finding silent for `quiet_s` seconds is told again after `after`.
#[must_use]
pub const fn retell_due(quiet_s: u64, after: Option<u64>) -> bool {
    match after {
        Some(limit) => quiet_s >= limit,
        None => false,
    }
}

impl Limits {
    /// The limits a config states.
    #[must_use]
    pub fn from_config(watch: &WatchConfig) -> Self {
        let gib = |n: u32| u64::from(n) * GIB;
        let minutes = |n: u32| u64::from(n) * 60;
        let optional = |n: u32| (n > 0).then(|| minutes(n));
        Self {
            disk_warn: gib(watch.disk_warn_gb),
            disk_stop: gib(watch.disk_stop_gb),
            growth: gib(watch.growth_limit_gb_per_min),
            file: gib(watch.file_limit_gb),
            stuck_after: minutes(watch.stuck_after_min),
            idle_free_merged: optional(watch.idle_free_merged_min),
            idle_free_review: optional(watch.idle_free_review_min),
            idle_park_working: optional(watch.idle_park_working_min),
            spawn_timeout: u64::from(watch.spawn_timeout_s),
            ask_remind: minutes(watch.ask_remind_min),
            merged_grace: minutes(watch.merged_grace_min),
            merged_idle: minutes(watch.merged_idle_min),
            closing_grace: u64::from(watch.closing_grace_s),
        }
    }

    /// Files smaller than this are not sampled between ticks. A file seen for the first time gets no growth verdict
    /// (only the size limit applies to it), so a file that crosses this floor is judged on growth from the next tick.
    #[must_use]
    pub const fn sample_floor(&self) -> u64 {
        self.growth / 4
    }
}

/// How full a volume is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskLevel {
    /// Enough room.
    Ok,
    /// Below the warning level.
    Warn,
    /// Below the stop level.
    Stop,
}

/// The level of a volume with `free` bytes left.
#[must_use]
pub const fn disk_level(free: u64, limits: &Limits) -> DiskLevel {
    if free < limits.disk_stop {
        DiskLevel::Stop
    } else if free < limits.disk_warn {
        DiskLevel::Warn
    } else {
        DiskLevel::Ok
    }
}

/// Why a file counts as runaway output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runaway {
    /// It grows by this many bytes per minute since the last tick.
    Growth(u64),
    /// It is this many bytes large.
    Size(u64),
}

/// The shortest interval growth is spread over: ticks closer together than this are judged as if a minute passed, so a
/// manual tick seconds after the last does not turn a little growth into a huge rate.
pub const MIN_INTERVAL_S: u64 = 60;

/// Whether a file of `size` bytes is runaway.
///
/// `previous` is its size at the last tick, `None` when it was not sampled then, and `elapsed_s` the seconds since
/// that tick. Growth is judged as a rate per minute, and only against a
/// previous sample: a file first seen is judged on its size alone.
#[must_use]
pub fn runaway(
    size: u64,
    previous: Option<u64>,
    elapsed_s: u64,
    limits: &Limits,
) -> Option<Runaway> {
    if size >= limits.file {
        return Some(Runaway::Size(size));
    }
    let grown = size.saturating_sub(previous?);
    let per_minute = grown.saturating_mul(60) / elapsed_s.max(MIN_INTERVAL_S);
    (per_minute >= limits.growth).then_some(Runaway::Growth(per_minute))
}

/// Whether a spawning task has waited for `SessionStart` for too long.
#[must_use]
pub const fn spawn_timed_out(age_s: u64, limits: &Limits) -> bool {
    age_s >= limits.spawn_timeout
}

/// What the stuck check makes of a working session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stuck {
    /// Recently active, or a tool runs: nothing to do.
    No,
    /// Quiet for too long and no earlier look at its screen: look now and compare next time.
    Sample,
    /// Quiet for too long and the screen is unchanged since the last look.
    Yes,
}

/// Decides the stuck check. `idle_s` is the time since the last hook event; `screen_unchanged` is `None` when the
/// screen was not looked at before; `after_s` is how long a quiet session may sit before it counts.
#[must_use]
pub const fn stuck_after(
    idle_s: Option<u64>,
    screen_unchanged: Option<bool>,
    after_s: u64,
) -> Stuck {
    let quiet = match idle_s {
        Some(idle) => idle >= after_s,
        None => false,
    };
    if !quiet {
        return Stuck::No;
    }
    match screen_unchanged {
        Some(true) => Stuck::Yes,
        Some(false) | None => Stuck::Sample,
    }
}

/// Seconds a `working` session may sit quiet with nothing pending before it is parked as a backlog item; `None` when
/// the state never parks (or the limit is off).
#[must_use]
pub const fn idle_park_after(state: TaskState, limits: &Limits) -> Option<u64> {
    match state {
        TaskState::Working => limits.idle_park_working,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::NeedsUser
        | TaskState::InReview
        | TaskState::Merged
        | TaskState::Closing
        | TaskState::Parking
        | TaskState::Closed
        | TaskState::Dropped
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parked => None,
    }
}

/// Seconds a session in `state` may sit idle at its prompt before it stops counting toward the In progress limit; `None` when the state
/// never frees one (or the limit is off).
#[must_use]
pub const fn idle_free_after(state: TaskState, limits: &Limits) -> Option<u64> {
    match state {
        TaskState::InReview => limits.idle_free_review,
        TaskState::Merged => limits.idle_free_merged,
        TaskState::Queued
        | TaskState::Spawning
        | TaskState::Working
        | TaskState::NeedsUser
        | TaskState::Closing
        | TaskState::Parking
        | TaskState::Closed
        | TaskState::Dropped
        | TaskState::Failed
        | TaskState::Interrupted
        | TaskState::Parked => None,
    }
}

/// Whether an ask waiting `age_s` seconds, last notified `since_notified_s` seconds ago (none: never), is due a
/// reminder.
#[must_use]
pub const fn ask_due(age_s: u64, since_notified_s: Option<u64>, limits: &Limits) -> bool {
    if age_s < limits.ask_remind {
        return false;
    }
    match since_notified_s {
        Some(since) => since >= limits.ask_remind,
        None => true,
    }
}

/// Lines of Claude Code's folder trust dialog, in its current and earlier wordings, lower case.
const TRUST_PROMPT_LINES: [&str; 5] = [
    "do you trust this folder",
    "do you trust the files in this folder",
    "yes, i trust this folder",
    "yes, proceed",
    "is this a project you created or one you trust",
];

/// Whether a screen shows Claude Code's folder trust dialog. "Yes, proceed" counts only beside the word "trust".
#[must_use]
pub fn trust_prompt(screen: &str) -> bool {
    let screen = screen.to_lowercase();
    TRUST_PROMPT_LINES
        .iter()
        .any(|line| screen.contains(line) && (*line != "yes, proceed" || screen.contains("trust")))
}

/// Lines that show Claude Code mid-turn or in a dialog that waits on the user, lower case.
const BUSY_SCREEN_LINES: [&str; 5] = [
    "esc to interrupt",
    "enter to select",
    "esc to cancel",
    "do you want to",
    "enter to confirm",
];

/// Where a terminal's cursor sits on a [`Screen`]: a line of its text and a column (in characters) on that line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// The index of the line, counted from the first line of the screen's text.
    pub line: usize,
    /// The number of characters left of the cursor on that line.
    pub column: usize,
}

/// What a host read off a surface: its text and, when the host can tell and the cursor falls inside the text, the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    /// The visible text, lines joined by `\n`.
    pub text: String,
    /// The cursor, when known.
    pub cursor: Option<Cursor>,
}

impl Screen {
    /// A screen of plain text whose cursor is unknown.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            cursor: None,
        }
    }
}

/// How many lines above the top border of the input box the busy phrases are looked for (the spinner line, queued
/// messages, a todo list).
const BUSY_WINDOW_ABOVE: usize = 4;

/// The prompt markers of Claude Code's input line.
const PROMPT_MARKERS: [char; 2] = ['>', '❯'];

fn prompt_rest(line: &str) -> Option<&str> {
    let line = line
        .trim()
        .trim_start_matches('│')
        .trim_end_matches('│')
        .trim();
    line.strip_prefix(PROMPT_MARKERS)
}

/// Whether the cursor stands on `line` right after its prompt marker, so what follows is a suggestion and no draft.
fn cursor_after_marker(line: &str, cursor: Cursor) -> bool {
    let before: String = line.chars().take(cursor.column).collect();
    let before = before.trim_matches(|c: char| c.is_whitespace() || c == '│');
    before.chars().count() == 1 && before.starts_with(PROMPT_MARKERS)
}

/// Whether a screen shows Claude Code at its idle prompt.
///
/// That is an input line (`>` or `❯`, inside a box border or not) as the last such line on the screen whose rest is
/// blank (U+00A0 counts as blank), or whose rest is a dim suggestion: the cursor stands on that line right after the
/// marker. With no turn running and no dialog open, a line typed into the pane then starts a new turn and lands in no
/// draft. Earlier prompt lines (the transcript's own, or an empty one above a draft) do not count. The busy phrases
/// count only from a few lines above the last prompt line to the bottom, so old text in the transcript does not block.
#[must_use]
pub fn idle_prompt(screen: &Screen) -> bool {
    prompt_state(screen) == PromptState::Idle
}

/// What the bottom of a screen shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptState {
    /// The folder trust dialog is open.
    Trust,
    /// No input line is on the screen.
    Absent,
    /// A busy phrase stands in the prompt window.
    Busy,
    /// The input line holds a draft: its text.
    Draft(String),
    /// The input line is empty or shows only a suggestion.
    Idle,
}

/// The busy phrase found in the prompt window of `screen`, if any.
#[must_use]
pub fn busy_phrase(screen: &Screen) -> Option<&'static str> {
    let lines: Vec<&str> = screen.text.lines().collect();
    let last = lines.iter().rposition(|line| prompt_rest(line).is_some());
    let from = last.map_or(0, |index| {
        let top = lines
            .get(..index)
            .and_then(|above| {
                above
                    .iter()
                    .rposition(|line| line.trim_start().starts_with('─'))
            })
            .unwrap_or(index);
        top.saturating_sub(BUSY_WINDOW_ABOVE)
    });
    let window = lines
        .get(from..)
        .unwrap_or_default()
        .join("\n")
        .to_lowercase();
    BUSY_SCREEN_LINES
        .iter()
        .find(|line| window.contains(**line))
        .copied()
}

/// Classifies the bottom of a screen: see [`idle_prompt`].
#[must_use]
pub fn prompt_state(screen: &Screen) -> PromptState {
    if trust_prompt(&screen.text) {
        return PromptState::Trust;
    }
    let lines: Vec<&str> = screen.text.lines().collect();
    let Some(index) = lines.iter().rposition(|line| prompt_rest(line).is_some()) else {
        return PromptState::Absent;
    };
    if busy_phrase(screen).is_some() {
        return PromptState::Busy;
    }
    let line = lines.get(index).copied().unwrap_or_default();
    let rest = prompt_rest(line).unwrap_or_default().trim();
    let suggestion = screen
        .cursor
        .is_some_and(|cursor| cursor.line == index && cursor_after_marker(line, cursor));
    if rest.is_empty() || suggestion {
        PromptState::Idle
    } else {
        PromptState::Draft(rest.to_owned())
    }
}

/// An acting stage of the tick whose mode is fixed in code, as `RuleId::mode` fixes a guard rule's.
///
/// A stage that does not act in shadow mode: it records a shadow finding or a `would-` event and changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickStage {
    /// The checked close of a merged task whose session idled through the merged grace.
    MergedGrace,
    /// The checked close of a working task that reported `done` and idled through the same grace.
    ReportedDone,
    /// The ending of a closing task's own session and processes.
    ClosingSession,
    /// The ending of what ended sessions left running and orphaned idle `tail` and `bash`.
    ReapStray,
    /// The ending of a session that writes a runaway file or whose volume is full.
    RunawayKill,
    /// The ladder step taken on a stuck session.
    StuckLadder,
    /// The line typed into a stuck session's pane.
    Nudge,
    /// The one line typed into a session that sat quiet at its prompt, and the one push when it stays quiet.
    QuietNudge,
    /// The close of dropped tasks, with their sessions and worktrees.
    DroppedClose,
    /// The ending of a session that never started within the spawn timeout.
    SpawnTimeout,
    /// The handling of a review part that went silent or never connected.
    ReviewWatch,
}

impl TickStage {
    /// Whether the stage acts: the closing stages do, being the same checked close `done` makes and touching only the task's
    /// own session and worktree, and the two nudges, which type one line into an idle prompt; every other stage stays in
    /// shadow mode.
    #[must_use]
    pub const fn acts(self) -> bool {
        match self {
            Self::MergedGrace
            | Self::ReportedDone
            | Self::ClosingSession
            | Self::Nudge
            | Self::QuietNudge => true,
            Self::ReapStray
            | Self::RunawayKill
            | Self::StuckLadder
            | Self::DroppedClose
            | Self::SpawnTimeout
            | Self::ReviewWatch => false,
        }
    }
}

/// How a merged task's session has behaved since the merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergedSession {
    /// The task has no live session.
    Gone,
    /// The session is live.
    Live {
        /// Seconds since its last hook event, none when there was none.
        idle_s: Option<u64>,
    },
}

/// Whether a merged task has lingered long enough to start closing.
///
/// The merge must be older than the grace and its session quiet as long, so a task that delivers in several pull
/// requests and keeps working after a merge is not closed under it.
#[must_use]
pub const fn merged_grace_over(age_s: u64, session: MergedSession, limits: &Limits) -> bool {
    if age_s < limits.merged_grace {
        return false;
    }
    match session {
        MergedSession::Gone => true,
        MergedSession::Live { idle_s } => match idle_s {
            Some(idle) => idle >= limits.merged_grace,
            None => true,
        },
    }
}

/// Seconds a tick may hold `tick.lock` before the next run calls it hung.
pub const TICK_HUNG_AFTER_S: u64 = 15 * 60;

/// Who holds `tick.lock` and since when: the first line of `tick.started`, `<pid> <unix seconds>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickStamp {
    /// The process running the tick.
    pub pid: u32,
    /// When it took the lock, in seconds since the Unix epoch.
    pub started_s: u64,
}

impl TickStamp {
    /// The text written to `tick.started`.
    #[must_use]
    pub fn render(&self) -> String {
        format!(
            "{} {}
",
            self.pid, self.started_s
        )
    }

    /// Reads the text of `tick.started`; `None` when it is not a stamp.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let pid = words.next()?.parse().ok()?;
        let started_s = words.next()?.parse().ok()?;
        Some(Self { pid, started_s })
    }

    /// Whether the tick that took the lock has held it for longer than [`TICK_HUNG_AFTER_S`] at `now_s`.
    #[must_use]
    pub const fn hung(&self, now_s: u64) -> bool {
        now_s.saturating_sub(self.started_s) > TICK_HUNG_AFTER_S
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_closing_stages_act() {
        for stage in [
            TickStage::MergedGrace,
            TickStage::ReportedDone,
            TickStage::ClosingSession,
            TickStage::Nudge,
            TickStage::QuietNudge,
        ] {
            assert!(stage.acts(), "{stage:?} acts");
        }
    }

    #[test]
    fn the_ladder_restarts_stay_in_shadow() {
        assert!(!TickStage::StuckLadder.acts(), "restart and retry");
    }

    #[test]
    fn many_sessions_needs_more_than_the_limit() {
        assert!(many_sessions(21, 20), "over the limit");
        assert!(!many_sessions(20, 20), "at the limit");
        assert!(!many_sessions(500, 0), "0 is off");
    }

    use super::*;

    #[test]
    fn a_tick_is_hung_only_past_the_threshold() {
        let stamp = TickStamp {
            pid: 7,
            started_s: 1000,
        };
        assert!(!stamp.hung(1000 + TICK_HUNG_AFTER_S), "exactly at it");
        assert!(stamp.hung(1001 + TICK_HUNG_AFTER_S), "past it");
        assert!(!stamp.hung(10), "a clock that went back");
    }

    #[test]
    fn a_stamp_round_trips_and_garbage_is_refused() {
        let stamp = TickStamp {
            pid: 42,
            started_s: 1_700_000_000,
        };
        assert_eq!(TickStamp::parse(&stamp.render()), Some(stamp));
        assert_eq!(TickStamp::parse(""), None);
        assert_eq!(TickStamp::parse("12"), None);
        assert_eq!(TickStamp::parse("a b"), None);
    }

    const LIMITS: Limits = Limits {
        disk_warn: 15,
        disk_stop: 5,
        growth: 100,
        file: 1000,
        stuck_after: 60,
        idle_free_merged: Some(120),
        idle_free_review: None,
        idle_park_working: None,
        spawn_timeout: 120,
        ask_remind: 600,
        merged_grace: 300,
        merged_idle: 3600,
        closing_grace: 60,
    };

    #[test]
    fn the_trust_dialog_is_recognized_in_every_wording() {
        for (screen, shown) in [
            (
                "Do you trust this folder?
> 1. Yes, I trust this folder
  2. No, exit",
                true,
            ),
            (
                " Do you trust the files in this folder?
 S:/Code/site/site",
                true,
            ),
            (
                "Accessing workspace:
Is this a project you created or one you trust?
 1. Yes, proceed",
                true,
            ),
            ("YES, I TRUST THIS FOLDER", true),
            (
                "> 1. Yes, proceed
  2. No",
                false,
            ),
            ("I trust the tests now; running cargo test", false),
            ("", false),
        ] {
            assert_eq!(trust_prompt(screen), shown, "{screen}");
        }
    }

    #[test]
    fn disk_levels_follow_the_two_thresholds() {
        for (free, level) in [
            (4, DiskLevel::Stop),
            (5, DiskLevel::Warn),
            (14, DiskLevel::Warn),
            (15, DiskLevel::Ok),
            (99, DiskLevel::Ok),
        ] {
            assert_eq!(disk_level(free, &LIMITS), level, "{free} bytes free");
        }
    }

    #[test]
    fn the_stuck_threshold_is_the_one_given() {
        for (idle, same, after, expected) in [
            (Some(59), Some(true), 60, Stuck::No),
            (Some(60), Some(true), 60, Stuck::Yes),
            (Some(60), None, 60, Stuck::Sample),
            (Some(100), Some(true), 0, Stuck::Yes),
            (None, Some(true), 0, Stuck::No),
        ] {
            assert_eq!(
                stuck_after(idle, same, after),
                expected,
                "{idle:?} {same:?} {after}"
            );
        }
    }

    #[test]
    fn only_working_parks_and_a_zero_limit_is_off() {
        let limits = Limits::from_config(&WatchConfig::default());
        assert_eq!(limits.idle_park_working, Some(7200), "default 120 min");
        for state in TaskState::ALL {
            let expected = (*state == TaskState::Working).then_some(7200);
            assert_eq!(idle_park_after(*state, &limits), expected, "{state}");
        }
        let off = WatchConfig {
            idle_park_working_min: 0,
            ..WatchConfig::default()
        };
        assert_eq!(Limits::from_config(&off).idle_park_working, None, "off");
    }

    #[test]
    fn only_merged_and_in_review_free_a_slot_when_idle() {
        let limits = Limits {
            idle_free_merged: Some(10),
            idle_free_review: Some(20),
            ..LIMITS
        };
        for state in TaskState::ALL {
            let expected = if *state == TaskState::InReview {
                Some(20)
            } else if *state == TaskState::Merged {
                Some(10)
            } else {
                None
            };
            assert_eq!(idle_free_after(*state, &limits), expected, "{state}");
        }
        assert_eq!(
            idle_free_after(TaskState::Merged, &LIMITS),
            Some(120),
            "merged"
        );
        assert_eq!(
            idle_free_after(TaskState::InReview, &LIMITS),
            None,
            "review off"
        );
    }

    #[test]
    fn runaway_is_size_or_growth() {
        for (size, previous, elapsed, expected) in [
            (50, None, 60, None),
            (99, Some(0), 60, None),
            (900, None, 60, None),
            (1000, None, 60, Some(Runaway::Size(1000))),
            (500, Some(350), 60, Some(Runaway::Growth(150))),
            (500, Some(450), 60, None),
            (1000, Some(1000), 60, Some(Runaway::Size(1000))),
            (900, Some(950), 60, None),
            (500, Some(350), 5, Some(Runaway::Growth(150))),
            (500, Some(350), 0, Some(Runaway::Growth(150))),
            (500, Some(200), 120, Some(Runaway::Growth(150))),
            (500, Some(350), 120, None),
            (900, Some(0), 3600, None),
        ] {
            assert_eq!(
                runaway(size, previous, elapsed, &LIMITS),
                expected,
                "size {size}, before {previous:?}, {elapsed} s"
            );
        }
    }

    #[test]
    fn the_spawn_timeout_is_inclusive() {
        assert!(!spawn_timed_out(119, &LIMITS), "just under");
        assert!(spawn_timed_out(120, &LIMITS), "at the limit");
    }

    #[test]
    fn a_session_is_stuck_only_when_quiet_idle_and_unchanged() {
        for (idle, same, expected) in [
            (None, None, Stuck::No),
            (Some(59), Some(true), Stuck::No),
            (Some(60), None, Stuck::Sample),
            (Some(60), Some(false), Stuck::Sample),
            (Some(600), Some(true), Stuck::Yes),
        ] {
            assert_eq!(
                stuck_after(idle, same, LIMITS.stuck_after),
                expected,
                "idle {idle:?}, unchanged {same:?}"
            );
        }
    }

    #[test]
    fn asks_are_reminded_once_per_interval() {
        for (age, since, due) in [
            (599, None, false),
            (600, None, true),
            (900, Some(100), false),
            (1300, Some(600), true),
        ] {
            assert_eq!(
                ask_due(age, since, &LIMITS),
                due,
                "age {age}, notified {since:?} ago"
            );
        }
    }

    #[test]
    fn the_merged_grace_is_inclusive() {
        assert!(
            !merged_grace_over(299, MergedSession::Gone, &LIMITS),
            "just under"
        );
        assert!(
            merged_grace_over(300, MergedSession::Gone, &LIMITS),
            "at the limit"
        );
    }

    #[test]
    fn the_merged_grace_waits_for_a_quiet_session() {
        let live = |idle_s| MergedSession::Live { idle_s };
        let cases = [
            (300, live(Some(300)), true, "quiet as long as the grace"),
            (300, live(Some(299)), false, "worked a moment ago"),
            (
                3_600,
                live(Some(10)),
                false,
                "a lead still working long after its first merge",
            ),
            (300, live(None), true, "no hook event yet"),
            (299, live(Some(900)), false, "the merge is too recent"),
        ];
        for (age, session, over, why) in cases {
            assert_eq!(merged_grace_over(age, session, &LIMITS), over, "{why}");
        }
    }

    #[test]
    fn a_finding_is_told_again_after_its_kinds_hours() {
        let mut watch = WatchConfig::default();
        assert_eq!(
            retell_after(&watch, FindingId::Stuck),
            Some(6 * 3600),
            "default"
        );
        watch.retell_after_h_by_rule.insert(FindingId::Stuck, 2);
        watch.retell_after_h_by_rule.insert(FindingId::Runaway, 0);
        assert_eq!(
            retell_after(&watch, FindingId::Stuck),
            Some(2 * 3600),
            "per kind"
        );
        assert_eq!(
            retell_after(&watch, FindingId::Runaway),
            None,
            "0 tells once"
        );
        assert_eq!(
            retell_after(&watch, FindingId::IdleSlot),
            Some(6 * 3600),
            "others keep the default"
        );
        assert!(!retell_due(2 * 3600 - 1, Some(2 * 3600)), "not yet");
        assert!(retell_due(2 * 3600, Some(2 * 3600)), "due");
        assert!(!retell_due(u64::MAX, None), "never");
    }

    #[test]
    fn limits_convert_the_config_units() {
        let limits = Limits::from_config(&WatchConfig::default());
        assert_eq!(limits.disk_warn, 15 * GIB, "disk warning");
        assert_eq!(limits.stuck_after, 30 * 60, "stuck after");
        assert_eq!(limits.idle_free_merged, Some(30 * 60), "idle free merged");
        assert_eq!(limits.idle_free_review, Some(60 * 60), "idle free review");
        let off = Limits::from_config(&WatchConfig {
            idle_free_merged_min: 0,
            idle_free_review_min: 0,
            ..WatchConfig::default()
        });
        assert_eq!(off.idle_free_merged, None, "merged off");
        assert_eq!(off.idle_free_review, None, "review off");
        assert_eq!(limits.spawn_timeout, 120, "spawn timeout");
        assert_eq!(limits.ask_remind, 120 * 60, "ask reminder");
        assert_eq!(limits.merged_grace, 10 * 60, "merged grace");
        assert_eq!(limits.merged_idle, 60 * 60, "merged idle");
        assert_eq!(limits.sample_floor(), GIB / 4, "sample floor");
    }

    #[test]
    fn an_empty_prompt_with_no_turn_or_dialog_is_idle() {
        let screens = [
            "────
> 
────
  ? for shortcuts",
            "│ >                │",
            "❯ ",
            "╭────╮
│ ❯                │
╰────╯",
        ];
        for screen in screens {
            assert!(idle_prompt(&Screen::plain(screen)), "{screen:?}");
        }
    }

    #[test]
    fn a_busy_screen_a_dialog_a_draft_or_no_prompt_is_not_idle() {
        let screens = [
            "✻ Thinking… (esc to interrupt)
────
> 
────",
            "Which one?
❯ 1. Yes
  2. No
Enter to select · Esc to cancel",
            "Do you want to proceed?
❯ 
",
            "────
> half typed
────",
            "just some output
and more output",
            "",
        ];
        for screen in screens {
            assert!(!idle_prompt(&Screen::plain(screen)), "{screen:?}");
        }
    }

    #[test]
    fn only_the_last_prompt_line_decides_idleness() {
        assert!(
            !idle_prompt(&Screen::plain(
                "────
> 
────
> half typed
────"
            )),
            "an empty prompt above a draft is not idle"
        );
        assert!(
            idle_prompt(&Screen::plain(
                "> some old prompt
an answer
────
> 
────"
            )),
            "a transcript prompt above an empty one is idle"
        );
    }

    fn at(text: &str, line: usize, column: usize) -> Screen {
        Screen {
            text: text.to_owned(),
            cursor: Some(Cursor { line, column }),
        }
    }

    #[test]
    fn a_suggestion_after_the_marker_is_idle_only_with_the_cursor_right_after_it() {
        let suggestion = "────\n>\u{a0}close the task\n────\n  ? for shortcuts";
        let boxed = "│ >\u{a0}close the task │";
        let draft = "────\n> half typed\n────";
        let rows = [
            (Screen::plain(suggestion), false, "no cursor"),
            (at(suggestion, 1, 2), true, "cursor after marker"),
            (at(suggestion, 1, 5), false, "cursor inside the text"),
            (at(suggestion, 2, 2), false, "cursor on another line"),
            (at(boxed, 0, 3), true, "boxed, cursor after marker"),
            (
                at(draft, 1, 2),
                true,
                "accepted: a draft with the cursor at its start",
            ),
            (at(draft, 1, 14), false, "cursor at the end of a draft"),
            (
                Screen::plain("────\n>\u{a0}\n────"),
                true,
                "non-breaking space is blank",
            ),
        ];
        for (screen, want, label) in rows {
            assert_eq!(idle_prompt(&screen), want, "{label}");
        }
    }

    #[test]
    fn busy_phrases_count_only_near_the_last_prompt_line() {
        let old = "Do you want to merge it?\nyes\n1\n2\n3\n4\n5\n────\n> \n────\n  ? for shortcuts";
        assert!(idle_prompt(&Screen::plain(old)), "old transcript text");
        let spinner = "1\n2\n✻ Working (esc to interrupt)\n\n────\n> \n────";
        assert!(
            !idle_prompt(&Screen::plain(spinner)),
            "spinner above the box"
        );
        assert_eq!(
            busy_phrase(&Screen::plain(spinner)),
            Some("esc to interrupt"),
            "phrase"
        );
        let tall = "✻ Working (esc to interrupt)\n1\n2\n3\n────\n> \n────";
        assert!(
            !idle_prompt(&Screen::plain(tall)),
            "spinner four lines above the box border"
        );
        let taller = "✻ Working (esc to interrupt)\n1\n2\n3\n4\n────\n> \n────";
        assert!(idle_prompt(&Screen::plain(taller)), "beyond the window");
        let footer = "────\n> \n────\n  auto mode on · esc to interrupt";
        assert!(!idle_prompt(&Screen::plain(footer)), "footer below the box");
        assert!(
            !idle_prompt(&Screen::plain("Do you want to proceed?\n❯ 1. Yes\n  2. No")),
            "dialog"
        );
    }
}
