//! The cycles of an improvement loop: how one ends, and whether the next may start. Pure; the store feeds it the facts.
//!
//! A cycle is one change of the loop, one pull request at most. Two of the refusals stop the loop until the user answers
//! ([`LoopStop`]): too many cycles in a row without a merge, and a metric that no longer improves. A lower metric is better.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::config::LoopConfig;
use crate::guard::ask::plain_label;
use crate::vocabulary::{MachineMode, text_enum};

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

/// The longest pick shown in a title or a question, in characters.
const PICK_CHARS: usize = 100;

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
    /// Whether the user let the loop go on after it, which clears both streaks.
    pub continued: bool,
}

/// How many cycles in a row brought no merge and no better metric, counted since the user last let the loop go on.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Streaks {
    /// Cycles without a merge.
    pub failed: u32,
    /// Cycles without a better metric than every cycle before them; one with no metric counts.
    pub stale: u32,
    /// The best metric of all.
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
        }
        streaks
    }
}

/// Why a loop stands still until the user answers.
#[derive(Debug, Clone, PartialEq)]
pub enum LoopStop {
    /// The last cycles all ended without a merge.
    Failed {
        /// Those cycles, each as `cycle 3 failed: <pick>`.
        cycles: Vec<String>,
    },
    /// The last cycles left the metric as it was or made it worse.
    Plateau {
        /// How many.
        cycles: u32,
        /// The best metric so far.
        best: Option<f64>,
    },
}

impl LoopStop {
    /// The stop a loop with these `cycles`, oldest first, stands in; `measured` says whether its goal names a metric.
    #[must_use]
    pub fn of(cycles: &[PastCycle], measured: bool, limits: LoopConfig) -> Option<Self> {
        let streaks = Streaks::of(cycles);
        if limits.max_failed > 0 && streaks.failed >= limits.max_failed {
            let count = usize::try_from(streaks.failed).unwrap_or(usize::MAX);
            let ended: Vec<String> = cycles
                .iter()
                .filter_map(|cycle| {
                    let outcome = cycle.outcome?;
                    Some(format!(
                        "cycle {} {outcome}: {}",
                        cycle.n,
                        short(&cycle.pick)
                    ))
                })
                .collect();
            let from = ended.len().saturating_sub(count);
            return Some(Self::Failed {
                cycles: ended.into_iter().skip(from).collect(),
            });
        }
        (measured && limits.plateau > 0 && streaks.stale >= limits.plateau).then_some(
            Self::Plateau {
                cycles: streaks.stale,
                best: streaks.best,
            },
        )
    }

    /// The question of the ask headed [`LOOP_HEADER`].
    #[must_use]
    pub fn question(&self) -> String {
        format!("The loop stopped: {self}. Go on, change the goal, or release it?")
    }
}

impl fmt::Display for LoopStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { cycles } => write!(
                f,
                "the last {} cycle(s) ended without a merge ({})",
                cycles.len(),
                cycles.join("; ")
            ),
            Self::Plateau { cycles, best } => {
                write!(f, "the last {cycles} cycle(s) did not improve the metric")?;
                match best {
                    Some(best) => write!(f, " (best {best}, lower is better)"),
                    None => f.write_str(" (no cycle measured it)"),
                }
            }
        }
    }
}

/// Why the next cycle may not start.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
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
}

/// The number of the cycle that may start now.
///
/// The refusals that need the user come before those that pass by themselves, so a stopped loop asks at once instead of
/// after the day's cap.
///
/// # Errors
///
/// Returns the first [`StartRefusal`] that holds.
pub fn check_start(facts: &StartFacts<'_>, limits: LoopConfig) -> Result<u32, StartRefusal> {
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
    if let Some(max) = facts.max_cycles.filter(|max| done >= max.get()) {
        return Err(StartRefusal::MaxCycles(max.get()));
    }
    if let Some(stop) = LoopStop::of(facts.cycles, facts.measured, limits) {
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
    /// A merged cycle names no pull request.
    #[error("a `merged` cycle needs `pr`, the URL of its merged pull request")]
    NoPr,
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
        let said = plain_label(answer).to_lowercase();
        let is = |option: &str| said == plain_label(option).to_lowercase();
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

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn short(pick: &str) -> String {
    let line = one_line(pick);
    if line.chars().count() <= PICK_CHARS {
        return line;
    }
    let cut: String = line.chars().take(PICK_CHARS).collect();
    format!("{}...", cut.trim_end())
}

/// The title of a cycle's ticket output: the same at its start and its end, so the end replaces the start.
#[must_use]
pub fn cycle_title(n: u32, pick: &str) -> String {
    format!("Cycle {n}: {}", short(pick))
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
    };

    fn ended(n: u32, outcome: CycleOutcome, metric: Option<f64>) -> PastCycle {
        PastCycle {
            n,
            pick: format!("pick {n}"),
            outcome: Some(outcome),
            metric,
            continued: false,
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
        let streak = LoopStop::Failed {
            cycles: vec![
                "cycle 2 failed: pick 2".to_owned(),
                "cycle 3 reverted: pick 3".to_owned(),
                "cycle 4 abandoned: pick 4".to_owned(),
            ],
        };
        let plateau = LoopStop::Plateau {
            cycles: 5,
            best: Some(9.0),
        };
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
            assert_eq!(check_start(&facts, LIMITS), expected, "{name}");
        }
    }

    #[test]
    fn a_limit_of_zero_turns_its_stop_off() {
        let off = LoopConfig {
            max_cycles_per_day: 0,
            max_failed: 0,
            plateau: 0,
        };
        let failed = all(&[CycleOutcome::Failed; 9]);
        let facts = StartFacts {
            last_day: 99,
            measured: true,
            ..facts(&failed)
        };
        assert_eq!(check_start(&facts, off), Ok(10), "nothing stops it");
    }

    #[test]
    fn streaks_are_counted_since_the_last_merge_improvement_or_go_on() {
        use CycleOutcome::{Failed, Merged};
        let mut continued = all(&[Failed, Failed, Failed, Failed]);
        if let Some(third) = continued.get_mut(2) {
            third.continued = true;
        }
        let cases = [
            ("none", vec![], (0, 0, None)),
            (
                "a merge clears",
                all(&[Failed, Failed, Merged]),
                (0, 3, None),
            ),
            ("a go-on clears both", continued, (1, 1, None)),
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
    fn the_question_names_the_cycles_and_every_option_is_an_answer() {
        let failed = all(&[CycleOutcome::Failed; 3]);
        let question = LoopStop::of(&failed, false, LIMITS).map(|stop| stop.question());
        assert_eq!(
            question.as_deref(),
            Some(
                "The loop stopped: the last 3 cycle(s) ended without a merge (cycle 1 failed: pick 1; cycle 2 failed: pick 2; \
                 cycle 3 failed: pick 3). Go on, change the goal, or release it?"
            )
        );
        for option in LOOP_OPTIONS {
            assert!(LoopAnswer::of(option).is_some(), "{option}");
        }
    }
}
