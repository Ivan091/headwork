//! The arithmetic of `headwork eval run` (`docs/evals.md`): the figures of a run, the baseline made of
//! several runs and the regressions against it. Pure.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The paid command that makes a release's baseline, as an `Allow` ask names it.
pub const RELEASE_BASELINE: &str = "headwork eval baseline";

/// The paid command that plays the live tier, as an `Allow` ask names it.
pub const LIVE_RUN: &str = "headwork eval run --tier live";

/// The paid command that the words after `headwork` run, when they run one. Asking for help runs none.
#[must_use]
pub fn paid_command(args: &[String]) -> Option<&'static str> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        return None;
    }
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'));
    if words.next()? != "eval" {
        return None;
    }
    match words.next()? {
        "baseline" => Some(RELEASE_BASELINE),
        "run" => {
            let live = args.iter().any(|arg| arg == "--tier=live")
                || args
                    .windows(2)
                    .any(|pair| pair[0] == "--tier" && pair[1] == "live");
            live.then_some(LIVE_RUN)
        }
        _ => None,
    }
}

/// Which way a figure gets worse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Worse {
    /// A larger value is a regression.
    Higher,
    /// A smaller value is a regression.
    Lower,
}

/// One number a run yields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Figure {
    /// 1 when the run passed.
    Passed,
    /// 1 when the hidden test passed.
    HiddenPassed,
    /// Marks the scripted user made.
    Marks,
    /// Items merged.
    Merged,
    /// Items merged with no touch.
    Untouched,
    /// Touches.
    Touches,
    /// Asks.
    Asks,
    /// Quiet gaps.
    QuietGaps,
    /// Hours of the quiet gaps.
    QuietHours,
    /// Tasks that lost their process.
    LostTasks,
    /// Sessions that were lost.
    LostSessions,
    /// Sessions after the first.
    Restarts,
    /// Hygiene checks that failed.
    HygieneFailures,
    /// The estimate of the spend, millionths of a dollar.
    CostMicros,
    /// Wall time in seconds.
    WallS,
}

impl Figure {
    /// The figure's name in reports and baselines.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::HiddenPassed => "hidden_passed",
            Self::Marks => "marks",
            Self::Merged => "merged",
            Self::Untouched => "untouched",
            Self::Touches => "touches",
            Self::Asks => "asks",
            Self::QuietGaps => "quiet_gaps",
            Self::QuietHours => "quiet_hours",
            Self::LostTasks => "lost_tasks",
            Self::LostSessions => "lost_sessions",
            Self::Restarts => "restarts",
            Self::HygieneFailures => "hygiene_failures",
            Self::CostMicros => "cost_micros",
            Self::WallS => "wall_s",
        }
    }

    /// The side on which the figure is a regression; none for one that flaps (wall time, quiet hours, cost).
    #[must_use]
    pub const fn worse(self) -> Option<Worse> {
        match self {
            Self::Passed | Self::HiddenPassed | Self::Merged | Self::Untouched => {
                Some(Worse::Lower)
            }
            Self::Marks
            | Self::Touches
            | Self::Asks
            | Self::QuietGaps
            | Self::LostTasks
            | Self::LostSessions
            | Self::Restarts
            | Self::HygieneFailures => Some(Worse::Higher),
            Self::QuietHours | Self::CostMicros | Self::WallS => None,
        }
    }
}

/// The figures of one run.
pub type Figures = BTreeMap<Figure, f64>;

/// The smallest and largest value of a figure over the runs of a case.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Range {
    /// The smallest.
    pub min: f64,
    /// The largest.
    pub max: f64,
}

/// What the runs were made with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    /// What the headwork under test says `--version` is.
    pub headwork: String,
    /// The claude that ran the sessions.
    pub claude: String,
    /// The models the tasks ran on, sorted.
    pub models: Vec<String>,
    /// The hash of the Claude configuration.
    pub config_hash: String,
}

/// The ranges of each case's figures, and what they were made with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Baseline {
    /// What the runs were made with.
    #[serde(flatten)]
    pub versions: Versions,
    /// Per case, per figure.
    pub cases: BTreeMap<String, BTreeMap<Figure, Range>>,
}

impl Baseline {
    /// The baseline of `runs`, each a case name and the figures of one run of it.
    #[must_use]
    pub fn of<'a>(
        versions: Versions,
        runs: impl IntoIterator<Item = (&'a str, &'a Figures)>,
    ) -> Self {
        let mut cases: BTreeMap<String, BTreeMap<Figure, Range>> = BTreeMap::new();
        for (case, figures) in runs {
            let ranges = cases.entry(case.to_owned()).or_default();
            for (&figure, &value) in figures {
                ranges
                    .entry(figure)
                    .and_modify(|range| {
                        range.min = range.min.min(value);
                        range.max = range.max.max(value);
                    })
                    .or_insert(Range {
                        min: value,
                        max: value,
                    });
            }
        }
        Self { versions, cases }
    }
}

/// A figure outside the baseline's range on the worse side.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Regression {
    /// The case.
    pub case: String,
    /// The figure.
    pub figure: Figure,
    /// The worst value of these runs.
    pub value: f64,
    /// The range of these runs.
    pub now: Range,
    /// The baseline's range.
    pub baseline: Range,
}

/// What a set of runs looks like next to a baseline.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Comparison {
    /// The regressions, by case and figure.
    pub regressions: Vec<Regression>,
    /// Cases the baseline does not have; none of their figures is a regression.
    pub new_cases: Vec<String>,
    /// What the runs were made with that differs from the baseline's, one line each.
    pub changed: Vec<String>,
}

/// Compares the runs of `current` with `baseline`.
#[must_use]
pub fn compare(baseline: &Baseline, current: &Baseline) -> Comparison {
    let mut found = Comparison {
        changed: changes(&baseline.versions, &current.versions),
        ..Comparison::default()
    };
    for (case, figures) in &current.cases {
        let Some(before) = baseline.cases.get(case) else {
            found.new_cases.push(case.clone());
            continue;
        };
        for (&figure, now) in figures {
            let Some((side, &range)) = figure.worse().zip(before.get(&figure)) else {
                continue;
            };
            let value = match side {
                Worse::Higher if now.max > range.max => now.max,
                Worse::Lower if now.min < range.min => now.min,
                Worse::Higher | Worse::Lower => continue,
            };
            found.regressions.push(Regression {
                case: case.clone(),
                figure,
                value,
                now: *now,
                baseline: range,
            });
        }
    }
    found
}

fn changes(before: &Versions, now: &Versions) -> Vec<String> {
    let models = |versions: &Versions| versions.models.join(", ");
    [
        ("headwork", before.headwork.clone(), now.headwork.clone()),
        ("Claude Code", before.claude.clone(), now.claude.clone()),
        ("model", models(before), models(now)),
        (
            "config hash",
            before.config_hash.clone(),
            now.config_hash.clone(),
        ),
    ]
    .into_iter()
    .filter(|(_, before, now)| before != now)
    .map(|(what, before, now)| format!("{what}: baseline `{before}`, now `{now}`"))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn figures(values: &[(Figure, f64)]) -> Figures {
        values.iter().copied().collect()
    }

    fn baseline(case: &str, runs: &[&[(Figure, f64)]]) -> Baseline {
        let runs: Vec<Figures> = runs.iter().map(|run| figures(run)).collect();
        Baseline::of(Versions::default(), runs.iter().map(|run| (case, run)))
    }

    #[test]
    fn a_baseline_holds_the_range_over_its_runs() {
        let made = baseline(
            "a",
            &[
                &[(Figure::Touches, 2.0)],
                &[(Figure::Touches, 0.0)],
                &[(Figure::Touches, 1.0)],
            ],
        );
        assert_eq!(
            made.cases["a"][&Figure::Touches],
            Range { min: 0.0, max: 2.0 },
            "min and max"
        );
    }

    #[test]
    fn only_the_worse_side_of_the_range_is_a_regression() {
        let cases: [(Figure, f64, bool); 8] = [
            (Figure::Touches, 3.0, true),
            (Figure::Touches, 0.0, false),
            (Figure::Touches, 2.0, false),
            (Figure::Passed, 0.0, true),
            (Figure::Passed, 3.0, false),
            (Figure::WallS, 900.0, false),
            (Figure::QuietHours, 900.0, false),
            (Figure::CostMicros, 900.0, false),
        ];
        for (figure, value, worse) in cases {
            let before = baseline("a", &[&[(figure, 1.0)], &[(figure, 2.0)]]);
            let now = baseline("a", &[&[(figure, value)]]);
            assert_eq!(
                !compare(&before, &now).regressions.is_empty(),
                worse,
                "{figure:?} {value}"
            );
        }
    }

    #[test]
    fn a_new_case_and_new_versions_are_noted_and_no_regression() {
        let before = baseline("a", &[&[(Figure::Passed, 1.0)]]);
        let mut now = baseline("b", &[&[(Figure::Passed, 0.0)]]);
        now.versions.headwork = "new".to_owned();
        let found = compare(&before, &now);
        assert!(found.regressions.is_empty(), "nothing to compare with");
        assert_eq!(found.new_cases, ["b"], "noted");
        assert_eq!(
            found.changed.len(),
            1,
            "one difference: {:?}",
            found.changed
        );
    }

    #[test]
    fn only_the_live_run_and_the_release_baseline_are_paid() {
        let cases = [
            ("eval baseline --release v1", Some(RELEASE_BASELINE)),
            ("--despite-pause eval baseline", Some(RELEASE_BASELINE)),
            ("eval run --tier live", Some(LIVE_RUN)),
            ("eval run -k 3 --tier=live --cases a", Some(LIVE_RUN)),
            ("eval run", None),
            ("eval run --tier fake", None),
            ("eval run --tier live --help", None),
            ("eval baseline -h", None),
            ("eval init live", None),
            ("eval support", None),
            ("board", None),
        ];
        for (line, paid) in cases {
            let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            assert_eq!(paid_command(&args), paid, "{line}");
        }
    }

    #[test]
    fn a_regression_holds_the_spread_of_these_runs() {
        let before = baseline("a", &[&[(Figure::Touches, 0.0)]]);
        let now = baseline("a", &[&[(Figure::Touches, 2.0)], &[(Figure::Touches, 0.0)]]);
        let found = compare(&before, &now);
        assert_eq!(
            found.regressions[0].now,
            Range { min: 0.0, max: 2.0 },
            "spread"
        );
    }

    #[test]
    fn a_baseline_round_trips_as_json() {
        let made = baseline("a", &[&[(Figure::LostSessions, 1.0)]]);
        let text = serde_json::to_string(&made).unwrap_or_default();
        assert!(text.contains(r#""lost_sessions""#), "{text}");
        assert_eq!(
            serde_json::from_str::<Baseline>(&text).ok(),
            Some(made),
            "{text}"
        );
    }
}
