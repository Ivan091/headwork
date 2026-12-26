//! The cycles of an improvement loop: how one ends, and whether the next may start. Pure; the store feeds it the facts.
//!
//! A cycle is one change of the loop, one pull request at most. Two of the refusals stop the loop until the user answers
//! ([`LoopStop`]): too many cycles in a row without a merge, and a metric that no longer improves. A stop is recorded on the
//! cycle it follows and stands until the user answered it, whatever the limits say later. A lower metric is better.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::backlog::one_line_text;
use crate::config::LoopConfig;
use crate::guard::ask::{RECOMMENDED, plain_label};
use crate::vocabulary::{MachineMode, PullState, text_enum};

text_enum!(
    /// How a cycle of an improvement loop ended.
    CycleOutcome, "cycle outcome" {
        /// Its pull request merged.
        Merged => "merged",
        /// The change did not work: red checks, a failed test, a refused review.
        Failed => "failed",
        /// Its change was merged and taken back.
        Reverted => "reverted",
        /// The loop gave the pick up.
        Abandoned => "abandoned",
    }
);

/// The header of the ask a stopped loop puts to the user.
pub const LOOP_HEADER: &str = "Loop";

/// The header of the ask for the new goal, after the user picked [`CHANGE_GOAL`]; its answer becomes the goal.
pub const LOOP_GOAL_HEADER: &str = "Loop goal";

/// The option that clears the streak and lets the loop start its next cycle.
pub const GO_ON: &str = "Go on (Recommended)";

/// The option that keeps the loop stopped until the user gave another goal.
pub const CHANGE_GOAL: &str = "Change the goal";

/// The option that releases the standing session.
pub const RELEASE: &str = "Release the loop";

/// The options of the ask headed [`LOOP_HEADER`], in order.
pub const LOOP_OPTIONS: [&str; 3] = [GO_ON, CHANGE_GOAL, RELEASE];

/// The header of the ask about pull requests of the loop that the git host cannot resolve.
pub const LOST_PR_HEADER: &str = "Loop PR";

/// The option that counts that pull request as closed, so it no longer holds the loop.
pub const COUNT_CLOSED: &str = "Count it as closed (Recommended)";

/// The options of the ask headed [`LOST_PR_HEADER`], in order.
pub const LOST_PR_OPTIONS: [&str; 2] = [COUNT_CLOSED, RELEASE];

/// The question of the ask headed [`LOST_PR_HEADER`] about the pull requests `urls` of the loop of item `item`.
#[must_use]
pub fn lost_pr_question(item: i64, urls: &[String]) -> String {
    format!(
        "The git host finds no {} of the loop of #{item}, or this login may not see it. Count it as closed and go on, or count it \
         as closed and release the loop?",
        urls.join(", ")
    )
}

/// The note of the block those pull requests put on the item.
#[must_use]
pub fn lost_pr_note(urls: &[String]) -> String {
    format!(
        "the loop cannot go on: the git host cannot resolve {}",
        urls.join(", ")
    )
    .replace('[', "(")
    .replace(']', ")")
}

/// Whether `answer` picks `option`, in any case and with or without the recommended mark.
#[must_use]
pub fn picks(answer: &str, option: &str) -> bool {
    plain_label(answer).to_lowercase() == plain_label(option).to_lowercase()
}

/// A pull request recorded for the loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopPr {
    /// Its URL, as the row has it.
    pub url: String,
    /// Where it was last known to be.
    pub state: PullState,
    /// Whether it is closed on the user's word alone, because the git host could not resolve it.
    pub written_off: bool,
}

/// The first pull request of the loop that is still open.
///
/// A row of the same pull request in another spelling that the git host called over settles an open one: the host answers
/// under its own spelling, so the row a worker typed is never updated. One closed on the user's word settles no other.
#[must_use]
pub fn open_pr_of(recorded: &[LoopPr]) -> Option<&str> {
    recorded
        .iter()
        .filter(|pr| pr.state == PullState::Open)
        .find(|open| {
            !recorded.iter().any(|other| {
                other.state != PullState::Open
                    && !other.written_off
                    && other.url != open.url
                    && same_pr(&other.url, &open.url)
            })
        })
        .map(|pr| pr.url.as_str())
}

/// A cycle that already started.
#[derive(Debug, Clone, PartialEq)]
pub struct PastCycle {
    /// Its number, 1 for the loop's first.
    pub n: u32,
    /// The change it picked.
    pub pick: String,
    /// How it ended, none while it runs.
    pub outcome: Option<CycleOutcome>,
    /// The metric measured at its end.
    pub metric: Option<f64>,
    /// The stop recorded after it.
    pub stopped: Option<LoopStop>,
    /// Whether the user let the loop go on after it, which clears both streaks.
    pub continued: bool,
    /// Whether the user gave another goal with that, which starts the best metric anew.
    pub new_goal: bool,
}

/// How many cycles in a row brought no merge and no better metric, counted since the user last let the loop go on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Streaks {
    /// Cycles without a merge.
    pub failed: u32,
    /// Cycles without a better metric than every merged cycle before them; one that did not merge or has no metric counts.
    pub stale: u32,
    /// The best metric of the merged cycles towards the goal.
    pub best: Option<f64>,
}

impl Streaks {
    /// The streaks at the end of `cycles`, oldest first. The first metric is the one to beat, so its cycle is not stale.
    #[must_use]
    pub fn of(cycles: &[PastCycle]) -> Self {
        let mut streaks = Self::default();
        for cycle in cycles {
            let Some(outcome) = cycle.outcome else {
                continue;
            };
            streaks.failed = if outcome == CycleOutcome::Merged {
                0
            } else {
                streaks.failed.saturating_add(1)
            };
            let better = cycle
                .metric
                .filter(|_| outcome == CycleOutcome::Merged)
                .filter(|value| streaks.best.is_none_or(|best| *value < best));
            if better.is_some() {
                streaks.best = better;
                streaks.stale = 0;
            } else {
                streaks.stale = streaks.stale.saturating_add(1);
            }
            if cycle.continued {
                streaks.failed = 0;
                streaks.stale = 0;
            }
            if cycle.new_goal {
                streaks.best = None;
            }
        }
        streaks
    }
}

/// Why a loop stands still until the user answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopStop {
    /// The cycle it followed.
    pub n: u32,
    /// Why, in a few words.
    pub reason: String,
    /// The note of the item's block, with the cycles that led to it; the block is the loop's own when it holds this note.
    pub note: String,
}

impl LoopStop {
    /// The stop a loop with these `cycles`, oldest first, stands in: the recorded one the user did not answer yet, else the
    /// one its streaks reach under `limits`. `measured` says whether its goal names a metric.
    #[must_use]
    pub fn of(cycles: &[PastCycle], measured: bool, limits: &LoopConfig) -> Option<Self> {
        let last = cycles.last()?;
        if let Some(stop) = last.stopped.as_ref().filter(|_| !last.continued) {
            return Some(stop.clone());
        }
        let streaks = Streaks::of(cycles);
        if limits.max_failed > 0 && streaks.failed >= limits.max_failed {
            let reason = format!("{} cycle(s) in a row ended without a merge", streaks.failed);
            return Some(Self::after(
                last.n,
                reason,
                &failed_picks(cycles, streaks.failed),
            ));
        }
        if measured && limits.plateau > 0 && streaks.stale >= limits.plateau {
            let best = streaks.best.map_or_else(
                || "no cycle measured it".to_owned(),
                |best| format!("best {best}, lower is better"),
            );
            let reason = format!(
                "{} cycle(s) in a row did not improve the metric ({best})",
                streaks.stale
            );
            return Some(Self::after(last.n, reason, ""));
        }
        None
    }

    fn after(n: u32, reason: String, detail: &str) -> Self {
        let note = format!("the loop stopped after cycle {n}: {reason}{detail}")
            .replace('[', "(")
            .replace(']', ")");
        Self { n, reason, note }
    }

    /// The question of the ask headed [`LOOP_HEADER`] about the loop of item `item`: short, and another one for each stop.
    #[must_use]
    pub fn question(&self, item: i64) -> String {
        format!(
            "The loop of #{item} stopped after cycle {}: {}. Go on, change the goal, or release it?",
            self.n, self.reason
        )
    }
}

impl fmt::Display for LoopStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.note)
    }
}

/// The last `count` ended cycles as `: cycle 3 failed: <pick>; ...`.
fn failed_picks(cycles: &[PastCycle], count: u32) -> String {
    let ended: Vec<String> = cycles
        .iter()
        .filter_map(|cycle| {
            let outcome = cycle.outcome?;
            Some(format!(
                "cycle {} {outcome}: {}",
                cycle.n,
                one_line_text(&cycle.pick)
            ))
        })
        .collect();
    let from = ended
        .len()
        .saturating_sub(usize::try_from(count).unwrap_or(usize::MAX));
    let last: Vec<String> = ended.into_iter().skip(from).collect();
    format!(": {}", last.join("; "))
}

/// Why the next cycle may not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartRefusal {
    /// The user released the standing session.
    #[error(
        "the user released this loop: start no new cycle, finish what is open and close yourself"
    )]
    Released,
    /// The machine parks, is parked or resumes.
    #[error("the machine is {0}: a cycle starts only while it is normal")]
    Machine(MachineMode),
    /// Dispatch is paused.
    #[error("dispatch is paused: no new cycle starts until the user resumes it")]
    DispatchPaused,
    /// The cycle before never ended.
    #[error("cycle {0} is still open: end it first with `loop_cycle` `end`")]
    CycleOpen(u32),
    /// The loop used up its cycles.
    #[error(
        "the loop ran all {0} cycle(s) of its `loop_max_cycles`: report what it reached and wait for the user"
    )]
    MaxCycles(u32),
    /// The loop waits for the user's answer.
    #[error("{0}")]
    Stopped(LoopStop),
    /// A pull request of the loop is open.
    #[error(
        "{0} is still open: a cycle starts only after the loop's last pull request merged or was closed"
    )]
    OpenPr(String),
    /// The day's cycles are used up.
    #[error(
        "{0} cycle(s) started in the last 24 hours, the most `[loop] max_cycles_per_day` allows: try again later"
    )]
    DailyCap(u32),
}

/// What [`check_start`] decides on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartFacts<'a> {
    /// Whether the user released the task.
    pub released: bool,
    /// The machine's mode.
    pub machine: MachineMode,
    /// Whether dispatch runs.
    pub dispatch_running: bool,
    /// The most cycles the loop runs, no limit when absent.
    pub max_cycles: Option<NonZeroU32>,
    /// Whether its goal names a metric.
    pub measured: bool,
    /// How many of its cycles started in the last 24 hours.
    pub last_day: u32,
    /// An open pull request of the loop.
    pub open_pr: Option<&'a str>,
    /// Every cycle so far, oldest first.
    pub cycles: &'a [PastCycle],
    /// The number of the last cycle before the current loop, 0 when the item had no other: the cycle limit and the stops see
    /// only the cycles after it.
    pub earlier: u32,
}

/// The number of the cycle that may start now.
///
/// A stop comes before the open pull request and the day's cap, so a stopped loop asks at once instead of after them.
///
/// # Errors
///
/// Returns the first [`StartRefusal`] that holds.
pub fn check_start(facts: &StartFacts<'_>, limits: &LoopConfig) -> Result<u32, StartRefusal> {
    if facts.released {
        return Err(StartRefusal::Released);
    }
    if facts.machine != MachineMode::Normal {
        return Err(StartRefusal::Machine(facts.machine));
    }
    if !facts.dispatch_running {
        return Err(StartRefusal::DispatchPaused);
    }
    if let Some(open) = facts.cycles.iter().find(|cycle| cycle.outcome.is_none()) {
        return Err(StartRefusal::CycleOpen(open.n));
    }
    let done = facts.cycles.last().map_or(0, |cycle| cycle.n);
    let ran = done.saturating_sub(facts.earlier);
    if let Some(max) = facts.max_cycles.filter(|max| ran >= max.get()) {
        return Err(StartRefusal::MaxCycles(max.get()));
    }
    let from = facts
        .cycles
        .partition_point(|cycle| cycle.n <= facts.earlier);
    let current = facts.cycles.get(from..).unwrap_or_default();
    if let Some(stop) = LoopStop::of(current, facts.measured, limits) {
        return Err(StartRefusal::Stopped(stop));
    }
    if let Some(url) = facts.open_pr {
        return Err(StartRefusal::OpenPr(url.to_owned()));
    }
    if limits.max_cycles_per_day > 0 && facts.last_day >= limits.max_cycles_per_day {
        return Err(StartRefusal::DailyCap(facts.last_day));
    }
    Ok(done.saturating_add(1))
}

/// Why a cycle cannot end as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EndRefusal {
    /// No cycle runs.
    #[error("no cycle is open: `loop_cycle` `start` begins one")]
    NoneOpen,
    /// The metric is no number to compare.
    #[error("`metric_value` is not a finite number")]
    BadMetric,
    /// The pull request is not one the loop's tasks reported.
    #[error("{0} is no pull request of this loop: `report` it as `pr` first")]
    NotOfLoop(String),
    /// A merged cycle names no pull request.
    #[error("a `merged` cycle needs `pr`, the URL of its merged pull request")]
    NoPr,
    /// The git host does not call the pull request merged.
    #[error("{url} is {}, not merged: end the cycle as `merged` only after the merge", where_it_is(*.state))]
    NotMerged {
        /// The pull request.
        url: String,
        /// Where the host says it is.
        state: Option<PullState>,
    },
    /// The pull request already ended an earlier cycle as merged.
    #[error("{url} already ended cycle {n} as merged: name this cycle's own pull request")]
    PrUsed {
        /// The pull request.
        url: String,
        /// The earlier cycle.
        n: u32,
    },
    /// A merged cycle of a measured loop has no metric.
    #[error(
        "a `merged` cycle of a loop with a metric needs `metric_value`, the number `{0}` prints now"
    )]
    NoMetric(String),
}

fn where_it_is(state: Option<PullState>) -> &'static str {
    state.map_or("unknown to the git host", PullState::as_str)
}

/// The pull request a cycle ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndPr<'a> {
    /// Its URL.
    pub url: &'a str,
    /// Where the git host says it is.
    pub state: Option<PullState>,
    /// Whether a task of the loop recorded it.
    pub of_loop: bool,
    /// The earlier cycle it ended as merged.
    pub used_by: Option<u32>,
}

/// What [`check_end`] decides on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndFacts<'a> {
    /// Whether a cycle is open.
    pub open: bool,
    /// The outcome asked for.
    pub outcome: CycleOutcome,
    /// The pull request named.
    pub pr: Option<EndPr<'a>>,
    /// The metric given.
    pub metric: Option<f64>,
    /// The loop's metric command.
    pub measured_by: Option<&'a str>,
}

/// Whether the open cycle may end as asked. The streaks rest on the outcome, so a `merged` one is checked.
///
/// # Errors
///
/// Returns the first [`EndRefusal`] that holds.
pub fn check_end(facts: &EndFacts<'_>) -> Result<(), EndRefusal> {
    if !facts.open {
        return Err(EndRefusal::NoneOpen);
    }
    if facts.metric.is_some_and(|value| !value.is_finite()) {
        return Err(EndRefusal::BadMetric);
    }
    if let Some(pr) = facts.pr.filter(|pr| !pr.of_loop) {
        return Err(EndRefusal::NotOfLoop(pr.url.to_owned()));
    }
    if facts.outcome != CycleOutcome::Merged {
        return Ok(());
    }
    let pr = facts.pr.ok_or(EndRefusal::NoPr)?;
    if pr.state != Some(PullState::Merged) {
        return Err(EndRefusal::NotMerged {
            url: pr.url.to_owned(),
            state: pr.state,
        });
    }
    if let Some(n) = pr.used_by {
        return Err(EndRefusal::PrUsed {
            url: pr.url.to_owned(),
            n,
        });
    }
    match (facts.measured_by, facts.metric) {
        (Some(command), None) => Err(EndRefusal::NoMetric(command.to_owned())),
        _ => Ok(()),
    }
}

/// Whether two URLs name the same pull request: the host, owner and name match in any case, a slash at the end is ignored.
#[must_use]
pub fn same_pr(one: &str, other: &str) -> bool {
    let bare = |url: &str| url.trim().trim_end_matches('/').to_ascii_lowercase();
    bare(one) == bare(other)
}

/// What the user answered to the ask headed [`LOOP_HEADER`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopAnswer {
    /// Clear the streak and go on.
    GoOn,
    /// Stay stopped until another goal is given.
    ChangeGoal,
    /// Release the standing session.
    Release,
}

impl LoopAnswer {
    /// The option `answer` picks; `None` for the user's own words, which change nothing by themselves.
    #[must_use]
    pub fn of(answer: &str) -> Option<Self> {
        let is = |option: &str| picks(answer, option);
        if is(GO_ON) {
            Some(Self::GoOn)
        } else if is(CHANGE_GOAL) {
            Some(Self::ChangeGoal)
        } else if is(RELEASE) {
            Some(Self::Release)
        } else {
            None
        }
    }
}

/// The goal an answer to the ask headed [`LOOP_GOAL_HEADER`] gives; `None` when it names none.
///
/// It loses the recommended mark and a list number such as `2.` or `2)`, and is otherwise as the user wrote it, a number at
/// its start included.
#[must_use]
pub fn goal_of(answer: &str) -> Option<String> {
    let text = answer.trim();
    let marked = text
        .len()
        .checked_sub(RECOMMENDED.len())
        .and_then(|at| text.split_at_checked(at))
        .filter(|(_, end)| end.eq_ignore_ascii_case(RECOMMENDED));
    let text = marked.map_or(text, |(goal, _)| goal).trim();
    let unnumbered = text
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .strip_prefix(['.', ')'])
        .filter(|rest| {
            rest.starts_with(char::is_whitespace) && text.starts_with(|c: char| c.is_ascii_digit())
        });
    let goal = unnumbered.unwrap_or(text).trim();
    (!goal.is_empty()).then(|| goal.to_owned())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The title of a cycle's ticket output: the same at its start and its end, so the end replaces the start.
#[must_use]
pub fn cycle_title(n: u32, pick: &str) -> String {
    format!("Cycle {n}: {}", one_line_text(pick))
}

/// How a cycle ended, for [`cycle_line`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CycleEnding<'a> {
    /// The outcome.
    pub outcome: CycleOutcome,
    /// Its pull request.
    pub pr: Option<&'a str>,
    /// The metric at its end.
    pub metric: Option<f64>,
}

/// The body of a cycle's ticket output: `Cycle N: <pick> because <why>, skipped <alternatives>; outcome <...>`.
#[must_use]
pub fn cycle_line(
    n: u32,
    pick: &str,
    why: &str,
    skipped: Option<&str>,
    ending: Option<CycleEnding<'_>>,
) -> String {
    let outcome = ending.map_or_else(
        || "open".to_owned(),
        |ending| {
            let pr = ending.pr.map(|url| format!(" {url}")).unwrap_or_default();
            let metric = ending
                .metric
                .map(|value| format!(", metric {value}"))
                .unwrap_or_default();
            format!("{}{pr}{metric}", ending.outcome)
        },
    );
    format!(
        "Cycle {n}: {} because {}, skipped {}; outcome {outcome}",
        one_line(pick),
        one_line(why),
        skipped.map_or_else(|| "nothing".to_owned(), one_line),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: LoopConfig = LoopConfig {
        max_cycles_per_day: 12,
        max_failed: 3,
        plateau: 5,
        ask_paths: Vec::new(),
    };

    fn ended(n: u32, outcome: CycleOutcome, metric: Option<f64>) -> PastCycle {
        PastCycle {
            n,
            pick: format!("pick {n}"),
            outcome: Some(outcome),
            metric,
            stopped: None,
            continued: false,
            new_goal: false,
        }
    }

    fn stop(n: u32, reason: &str, detail: &str) -> LoopStop {
        LoopStop {
            n,
            reason: reason.to_owned(),
            note: format!("the loop stopped after cycle {n}: {reason}{detail}"),
        }
    }

    fn all(outcomes: &[CycleOutcome]) -> Vec<PastCycle> {
        (1..)
            .zip(outcomes)
            .map(|(n, outcome)| ended(n, *outcome, None))
            .collect()
    }

    fn measured(values: &[Option<f64>]) -> Vec<PastCycle> {
        (1..)
            .zip(values)
            .map(|(n, value)| ended(n, CycleOutcome::Merged, *value))
            .collect()
    }

    const fn facts(cycles: &[PastCycle]) -> StartFacts<'_> {
        StartFacts {
            released: false,
            machine: MachineMode::Normal,
            dispatch_running: true,
            max_cycles: None,
            measured: false,
            last_day: 0,
            open_pr: None,
            cycles,
            earlier: 0,
        }
    }

    fn with<'a>(
        cycles: &'a [PastCycle],
        change: impl FnOnce(&mut StartFacts<'a>),
    ) -> StartFacts<'a> {
        let mut facts = facts(cycles);
        change(&mut facts);
        facts
    }

    #[test]
    fn table_of_every_start_refusal_and_the_happy_path() {
        use CycleOutcome::{Abandoned, Failed, Merged, Reverted};
        let none: &[PastCycle] = &[];
        let two = &all(&[Merged, Failed]);
        let failed = &all(&[Merged, Failed, Reverted, Abandoned]);
        let flat = &measured(&[Some(9.0), Some(9.0), Some(10.0), None, Some(9.0), Some(9.5)]);
        let mut open = all(&[Merged]);
        open.push(PastCycle {
            outcome: None,
            ..ended(2, Merged, None)
        });
        let open = &open;
        let stopped = |stop: LoopStop| Err(StartRefusal::Stopped(stop));
        let streak = stop(
            4,
            "3 cycle(s) in a row ended without a merge",
            ": cycle 2 failed: pick 2; cycle 3 reverted: pick 3; cycle 4 abandoned: pick 4",
        );
        let plateau = stop(
            6,
            "5 cycle(s) in a row did not improve the metric (best 9, lower is better)",
            "",
        );
        let url = "https://x/pull/1";
        let cases: Vec<(&str, StartFacts<'_>, Result<u32, StartRefusal>)> = vec![
            ("the first cycle", facts(none), Ok(1)),
            ("the third cycle", facts(two), Ok(3)),
            (
                "released",
                with(two, |f| f.released = true),
                Err(StartRefusal::Released),
            ),
            (
                "parking",
                with(two, |f| f.machine = MachineMode::Parking),
                Err(StartRefusal::Machine(MachineMode::Parking)),
            ),
            (
                "parked",
                with(two, |f| f.machine = MachineMode::Parked),
                Err(StartRefusal::Machine(MachineMode::Parked)),
            ),
            (
                "resuming",
                with(two, |f| f.machine = MachineMode::Resuming),
                Err(StartRefusal::Machine(MachineMode::Resuming)),
            ),
            (
                "dispatch paused",
                with(two, |f| f.dispatch_running = false),
                Err(StartRefusal::DispatchPaused),
            ),
            ("a cycle open", facts(open), Err(StartRefusal::CycleOpen(2))),
            (
                "one cycle left",
                with(two, |f| f.max_cycles = NonZeroU32::new(3)),
                Ok(3),
            ),
            (
                "all cycles used",
                with(two, |f| f.max_cycles = NonZeroU32::new(2)),
                Err(StartRefusal::MaxCycles(2)),
            ),
            (
                "one start left today",
                with(two, |f| f.last_day = 11),
                Ok(3),
            ),
            (
                "the day used up",
                with(two, |f| f.last_day = 12),
                Err(StartRefusal::DailyCap(12)),
            ),
            (
                "an open pull request",
                with(two, |f| f.open_pr = Some(url)),
                Err(StartRefusal::OpenPr(url.to_owned())),
            ),
            ("a fail streak", facts(failed), stopped(streak.clone())),
            (
                "a fail streak asks before the day's cap",
                with(failed, |f| f.last_day = 12),
                stopped(streak),
            ),
            (
                "a plateau",
                with(flat, |f| f.measured = true),
                stopped(plateau),
            ),
            ("no metric, no plateau", facts(flat), Ok(7)),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(check_start(&facts, &LIMITS), expected, "{name}");
        }
    }

    #[test]
    fn an_earlier_loops_cycles_count_against_no_limit_and_stop_nothing() {
        let failed = &all(&[CycleOutcome::Failed; 3]);
        let after = with(failed, |f| {
            f.max_cycles = NonZeroU32::new(1);
            f.earlier = 3;
        });
        assert_eq!(check_start(&after, &LIMITS), Ok(4));
        let part = with(failed, |f| f.earlier = 1);
        assert_eq!(check_start(&part, &LIMITS), Ok(4), "two of its own");
    }

    #[test]
    fn a_recorded_stop_stands_whatever_the_limits_say() {
        let mut recorded = all(&[CycleOutcome::Merged]);
        if let Some(last) = recorded.last_mut() {
            last.stopped = Some(stop(1, "an older limit", ""));
        }
        let recorded = &recorded;
        let stopped = Err(StartRefusal::Stopped(stop(1, "an older limit", "")));
        let cases = [
            ("alone", facts(recorded), stopped.clone()),
            (
                "before an open pull request",
                with(recorded, |f| f.open_pr = Some("https://x/pull/1")),
                stopped,
            ),
            (
                "after the cycle limit",
                with(recorded, |f| f.max_cycles = NonZeroU32::new(1)),
                Err(StartRefusal::MaxCycles(1)),
            ),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(check_start(&facts, &LIMITS), expected, "{name}");
        }
        let mut answered = recorded.clone();
        if let Some(last) = answered.last_mut() {
            last.continued = true;
        }
        assert_eq!(check_start(&facts(&answered), &LIMITS), Ok(2), "answered");
    }

    #[test]
    fn a_limit_of_zero_turns_its_stop_off() {
        let off = LoopConfig {
            max_cycles_per_day: 0,
            max_failed: 0,
            plateau: 0,
            ask_paths: Vec::new(),
        };
        let failed = all(&[CycleOutcome::Failed; 9]);
        let facts = StartFacts {
            last_day: 99,
            measured: true,
            ..facts(&failed)
        };
        assert_eq!(check_start(&facts, &off), Ok(10), "nothing stops it");
    }

    #[test]
    fn streaks_are_counted_since_the_last_merge_improvement_or_go_on() {
        use CycleOutcome::{Failed, Merged};
        let mut continued = all(&[Failed, Failed, Failed, Failed]);
        if let Some(third) = continued.get_mut(2) {
            third.continued = true;
        }
        let mut other_goal = measured(&[Some(9.0), Some(9.0), Some(40.0), Some(41.0)]);
        if let Some(second) = other_goal.get_mut(1) {
            second.continued = true;
            second.new_goal = true;
        }
        let mut unmerged = measured(&[Some(9.0)]);
        unmerged.push(ended(2, Failed, Some(1.0)));
        let cases = [
            ("none", vec![], (0, 0, None)),
            (
                "a merge clears",
                all(&[Failed, Failed, Merged]),
                (0, 3, None),
            ),
            ("a go-on clears both", continued, (1, 1, None)),
            (
                "another goal has another best",
                other_goal,
                (0, 1, Some(40.0)),
            ),
            (
                "only a merged cycle improves the metric",
                unmerged,
                (1, 1, Some(9.0)),
            ),
            (
                "a lower metric clears",
                measured(&[Some(9.0), Some(9.0), Some(8.5)]),
                (0, 0, Some(8.5)),
            ),
            (
                "the first metric is the baseline",
                measured(&[None, Some(9.0), Some(12.0)]),
                (0, 1, Some(9.0)),
            ),
        ];
        for (name, cycles, (failed, stale, best)) in cases {
            let expected = Streaks {
                failed,
                stale,
                best,
            };
            assert_eq!(Streaks::of(&cycles), expected, "{name}");
        }
    }

    #[test]
    fn only_an_option_answers_the_stop() {
        let cases = [
            ("Go on (Recommended)", Some(LoopAnswer::GoOn)),
            ("go on", Some(LoopAnswer::GoOn)),
            ("Change the goal", Some(LoopAnswer::ChangeGoal)),
            ("Release the loop", Some(LoopAnswer::Release)),
            ("Go on tomorrow", None),
            ("do not release the loop", None),
            ("", None),
        ];
        for (answer, expected) in cases {
            assert_eq!(LoopAnswer::of(answer), expected, "{answer:?}");
        }
    }

    #[test]
    fn the_output_says_the_pick_the_reason_and_the_outcome_on_one_line() {
        assert_eq!(
            cycle_line(2, "cache\nthe build", "it is slow", None, None),
            "Cycle 2: cache the build because it is slow, skipped nothing; outcome open"
        );
        let ending = CycleEnding {
            outcome: CycleOutcome::Merged,
            pr: Some("https://x/pull/1"),
            metric: Some(4.5),
        };
        assert_eq!(
            cycle_line(2, "cache", "slow", Some("rewrite; wait"), Some(ending)),
            "Cycle 2: cache because slow, skipped rewrite; wait; outcome merged https://x/pull/1, metric 4.5"
        );
        let long = cycle_title(3, &"é".repeat(500));
        assert!(long.chars().count() < 200, "{long}");
        assert!(long.starts_with("Cycle 3: é"), "{long}");
    }

    #[test]
    fn the_question_is_short_and_the_note_fits_a_block() {
        let mut failed = all(&[CycleOutcome::Failed; 3]);
        if let Some(first) = failed.first_mut() {
            first.pick = "add #[inline]\nto hot paths".to_owned();
        }
        let stop = LoopStop::of(&failed, false, &LIMITS);
        assert_eq!(
            stop.as_ref().map(|stop| stop.question(7)).as_deref(),
            Some(
                "The loop of #7 stopped after cycle 3: 3 cycle(s) in a row ended without a merge. Go on, change the goal, or \
                 release it?"
            )
        );
        let note = stop.map(|stop| stop.note).unwrap_or_default();
        assert!(note.contains("add #(inline) to hot paths"), "{note}");
        assert!(!note.contains(['[', ']', '\n']), "{note}");
        for option in LOOP_OPTIONS {
            assert!(LoopAnswer::of(option).is_some(), "{option}");
        }
    }

    const PR: EndPr<'static> = EndPr {
        url: "https://x/pull/1",
        state: Some(PullState::Merged),
        of_loop: true,
        used_by: None,
    };

    const MERGED: EndFacts<'static> = EndFacts {
        open: true,
        outcome: CycleOutcome::Merged,
        pr: Some(PR),
        metric: Some(1.0),
        measured_by: Some("count.sh"),
    };

    #[test]
    fn table_of_the_end_refusals_of_every_outcome() {
        let failed = EndFacts {
            outcome: CycleOutcome::Failed,
            pr: None,
            metric: None,
            ..MERGED
        };
        let closed = EndFacts {
            open: false,
            ..failed
        };
        let nan = EndFacts {
            metric: Some(f64::NAN),
            ..failed
        };
        let foreign = EndFacts {
            pr: Some(EndPr {
                of_loop: false,
                ..PR
            }),
            ..failed
        };
        let not_of_loop = EndRefusal::NotOfLoop(PR.url.to_owned());
        let cases = [
            ("failed with nothing else", failed, Ok(())),
            ("no open cycle", closed, Err(EndRefusal::NoneOpen)),
            (
                "a metric that is no number",
                nan,
                Err(EndRefusal::BadMetric),
            ),
            ("a foreign pull request", foreign, Err(not_of_loop)),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(check_end(&facts), expected, "{name}");
        }
    }

    #[test]
    fn table_of_what_a_merged_end_needs() {
        let with_pr = |pr| EndFacts { pr, ..MERGED };
        let in_state = |state| with_pr(Some(EndPr { state, ..PR }));
        let not_merged = |state| {
            Err(EndRefusal::NotMerged {
                url: PR.url.to_owned(),
                state,
            })
        };
        let used = with_pr(Some(EndPr {
            used_by: Some(1),
            ..PR
        }));
        let was_used = EndRefusal::PrUsed {
            url: PR.url.to_owned(),
            n: 1,
        };
        let unmeasured = EndFacts {
            metric: None,
            ..MERGED
        };
        let no_metric = EndRefusal::NoMetric("count.sh".to_owned());
        let open = Some(PullState::Open);
        let cases = [
            ("all of it", MERGED, Ok(())),
            ("no pull request", with_pr(None), Err(EndRefusal::NoPr)),
            ("an open one", in_state(open), not_merged(open)),
            (
                "one the host does not know",
                in_state(None),
                not_merged(None),
            ),
            ("one used before", used, Err(was_used)),
            ("no metric", unmeasured, Err(no_metric)),
        ];
        for (name, facts, expected) in cases {
            assert_eq!(check_end(&facts), expected, "{name}");
        }
    }

    #[test]
    fn a_pull_request_is_the_same_in_any_spelling() {
        let url = "https://github.com/acme/demo/pull/1";
        for same in [url, "https://github.com/Acme/Demo/pull/1/"] {
            assert!(same_pr(url, same), "{same}");
        }
        assert!(!same_pr(url, "https://github.com/acme/demo/pull/11"), "11");
    }

    #[test]
    fn an_open_row_is_settled_by_the_same_pull_request_in_another_spelling() {
        use PullState::{Closed, Merged, Open};
        let url = "https://github.com/acme/demo/pull/1";
        let slash = "https://github.com/acme/demo/pull/1/";
        let other = "https://github.com/acme/demo/pull/2";
        let row = |url: &str, state| LoopPr {
            url: url.to_owned(),
            state,
            written_off: false,
        };
        let written_off = LoopPr {
            written_off: true,
            ..row(slash, Closed)
        };
        let cases = [
            ("none", vec![], None),
            ("open", vec![row(url, Open)], Some(url)),
            ("over", vec![row(url, Merged), row(other, Closed)], None),
            ("settled", vec![row(slash, Open), row(url, Merged)], None),
            (
                "both open",
                vec![row(slash, Open), row(url, Open)],
                Some(slash),
            ),
            (
                "another",
                vec![row(url, Merged), row(other, Open)],
                Some(other),
            ),
            (
                "closed on the user's word, then found open",
                vec![written_off, row(url, Open)],
                Some(url),
            ),
        ];
        for (name, rows, expected) in cases {
            assert_eq!(open_pr_of(&rows), expected, "{name}");
        }
    }

    #[test]
    fn a_goal_keeps_the_number_it_starts_with() {
        let cases = [
            ("50% fewer spawns", Some("50% fewer spawns")),
            ("2x faster build (Recommended)", Some("2x faster build")),
            ("2. Smaller binary (recommended)", Some("Smaller binary")),
            ("3) Fewer spawns", Some("Fewer spawns")),
            ("1.5x faster", Some("1.5x faster")),
            (". dots", Some(". dots")),
            ("100", Some("100")),
            ("  ", None),
            ("(Recommended)", None),
        ];
        for (answer, expected) in cases {
            assert_eq!(goal_of(answer).as_deref(), expected, "{answer:?}");
        }
    }
}
