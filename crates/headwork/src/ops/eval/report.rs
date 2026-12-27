//! What `eval run` leaves under `target/headwork-eval-results/<stamp>/`: one JSON file per run and `summary.md`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use headwork_core::eval::{Baseline, Comparison, Figure, Figures, Range, Versions};
use headwork_core::numbers::utc_seconds;
use serde::Serialize;
use serde_json::Value;

/// One hygiene check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hygiene {
    /// `worktree`, `processes`, `host`, `recap` or `report`, and in the live tier `session` and `token`.
    pub name: String,
    /// It holds.
    pub ok: bool,
    /// What was found.
    pub detail: String,
}

/// The result of one run of one case.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunResult {
    /// The case.
    pub case: String,
    /// Its number, from 1.
    pub run: u32,
    /// `done`, `cancelled`, `blocked`, `timeout` or `error`.
    pub ended: String,
    /// Done, the hidden test passed, no mark and every hygiene check holds.
    pub passed: bool,
    /// The hidden test exited with 0.
    pub hidden_passed: bool,
    /// What the hidden test ended with and printed.
    pub hidden_detail: String,
    /// The figures.
    pub figures: Figures,
    /// What the scripted user marked.
    pub marks: Vec<String>,
    /// The hygiene checks.
    pub hygiene: Vec<Hygiene>,
    /// What the forge's `gh` refused: a gap in the suite, not a fault of headwork, so it fails nothing.
    pub refused: Vec<String>,
    /// For a case whose items are meant to conflict, what showed that they did; empty when none happened, which fails
    /// nothing.
    pub conflicts: Option<Vec<String>>,
    /// The models the tasks ran on.
    pub models: Vec<String>,
    /// `headwork numbers --json` over the home.
    pub numbers: Value,
    /// Why the run could not be played to the end.
    pub error: Option<String>,
    /// The eval home, kept for inspection.
    pub home: String,
}

impl RunResult {
    /// The runner could not play the run to the end, or could not judge all of it.
    #[must_use]
    pub fn could_not_be_played(&self) -> bool {
        self.error.is_some() || self.ended == "error"
    }

    /// The run says nothing sure about the headwork under test: it could not be played, or it failed without its items
    /// getting done, as a timeout or a block from an expired login or a usage limit does. A baseline of releases must not
    /// hold it unasked.
    pub(super) fn is_suspect(&self) -> bool {
        self.could_not_be_played() || (!self.passed && self.ended != "done")
    }

    /// The result of a run that could not be played.
    pub(super) fn failed(case: &str, run: u32, error: &str, wall: Duration) -> Self {
        let mut figures: Figures = [Figure::HiddenPassed, Figure::Merged, Figure::Untouched]
            .into_iter()
            .map(|figure| (figure, 0.0))
            .collect();
        figures.insert(Figure::WallS, wall.as_secs_f64().round());
        let mut result = Self {
            case: case.to_owned(),
            run,
            ended: "error".to_owned(),
            passed: false,
            hidden_passed: false,
            hidden_detail: String::new(),
            figures,
            marks: Vec::new(),
            hygiene: Vec::new(),
            refused: Vec::new(),
            conflicts: None,
            models: Vec::new(),
            numbers: Value::Null,
            error: Some(error.to_owned()),
            home: String::new(),
        };
        result.settle_passed();
        result
    }

    /// Adds why the run went wrong after it was scored, and judges it again.
    pub(super) fn add_error(&mut self, why: &str) {
        self.error = Some(
            self.error
                .take()
                .map_or_else(|| why.to_owned(), |first| format!("{first}; {why}")),
        );
        self.settle_passed();
    }

    /// Adds a hygiene check made after the run was scored, and judges the run again.
    pub(super) fn add_hygiene(&mut self, check: Hygiene) {
        self.hygiene.push(check);
        let failures = self.hygiene.iter().filter(|check| !check.ok).count();
        self.figures.insert(
            Figure::HygieneFailures,
            f64::from(u32::try_from(failures).unwrap_or(u32::MAX)),
        );
        self.settle_passed();
    }

    /// Judges whether the run passed, from what it holds.
    pub(super) fn settle_passed(&mut self) {
        self.passed = self.ended == "done"
            && self.error.is_none()
            && self.hidden_passed
            && self.marks.is_empty()
            && self.hygiene.iter().all(|check| check.ok);
        self.figures
            .insert(Figure::Passed, if self.passed { 1.0 } else { 0.0 });
    }
}

/// A run's JSON file: the run and what it was made with; its `models` are the run's own.
#[derive(Debug, Serialize)]
struct RunFile<'a> {
    #[serde(flatten)]
    run: &'a RunResult,
    headwork: &'a str,
    claude: &'a str,
    config_hash: &'a str,
}

/// What the runs were compared with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Against {
    /// Nothing: none was asked for.
    Nothing,
    /// The file `--baseline` named.
    File {
        /// The file.
        path: String,
    },
    /// The stored baseline of the newest release that has one.
    Release {
        /// The release.
        tag: String,
        /// The file.
        path: String,
    },
    /// A live run found no stored baseline.
    NoneStored,
}

impl Against {
    /// The line of `summary.md` that says it, empty when there is nothing to say.
    fn line(&self) -> String {
        match self {
            Self::Nothing => String::new(),
            Self::File { path } => format!("Compared with the baseline `{path}`.\n\n"),
            Self::Release { tag, path } => format!(
                "Compared with the stored baseline of release {tag}, the newest release that has one (`{path}`).\n\n"
            ),
            Self::NoneStored => "No stored baseline, so nothing is compared. Make one with \
                                 `headwork eval baseline --release <tag>`.\n\n"
                .to_owned(),
        }
    }
}

/// Everything `eval run` found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    /// The folder the files are in.
    pub folder: String,
    /// What the runs were made with.
    pub versions: Versions,
    /// The runs, by case and number.
    pub runs: Vec<RunResult>,
    /// What the runs were compared with.
    pub against: Against,
    /// The comparison, when there was something to compare with.
    pub comparison: Option<Comparison>,
}

impl Report {
    /// Every run passed and nothing regressed.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.runs.iter().all(|run| run.passed)
            && self
                .comparison
                .as_ref()
                .is_none_or(|found| found.regressions.is_empty())
    }

    /// The baseline these runs make.
    #[must_use]
    pub fn baseline(&self) -> Baseline {
        Baseline::of(
            self.versions.clone(),
            self.runs
                .iter()
                .map(|run| (run.case.as_str(), &run.figures)),
        )
    }

    /// `summary.md`.
    #[must_use]
    pub fn markdown(&self) -> String {
        let versions = &self.versions;
        let mut text = format!(
            "# headwork eval run\n\nheadwork `{}`, claude `{}`, models {}, config hash `{}`\n\n",
            versions.headwork,
            versions.claude,
            versions.models.join(", "),
            versions.config_hash
        );
        text.push_str(&self.against.line());
        text.push_str(&self.differences());
        let shown: Vec<Figure> = [
            Figure::Merged,
            Figure::Untouched,
            Figure::Touches,
            Figure::Asks,
            Figure::QuietGaps,
            Figure::QuietHours,
            Figure::LostTasks,
            Figure::LostSessions,
            Figure::Restarts,
            Figure::CostMicros,
            Figure::WallS,
        ]
        .into();
        let names: Vec<&str> = shown.iter().map(|figure| figure.name()).collect();
        let _ = writeln!(
            text,
            "| case | run | pass | ended | hidden | {} | marks | hygiene failures |",
            names.join(" | ")
        );
        let _ = writeln!(text, "|{}", "---|".repeat(shown.len() + 7));
        for run in &self.runs {
            let figures: Vec<String> = shown
                .iter()
                .map(|figure| {
                    run.figures
                        .get(figure)
                        .map_or_else(|| "-".to_owned(), f64::to_string)
                })
                .collect();
            let failed: Vec<String> = run
                .hygiene
                .iter()
                .filter(|check| !check.ok)
                .map(|check| format!("{}: {}", check.name, check.detail))
                .collect();
            let _ = writeln!(
                text,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                run.case,
                run.run,
                yes(run.passed),
                run.ended,
                yes(run.hidden_passed),
                figures.join(" | "),
                cell(&run.marks),
                cell(&failed),
            );
        }
        for run in self.runs.iter().filter(|run| run.error.is_some()) {
            let _ = writeln!(
                text,
                "\n{} run {} failed: {}",
                run.case,
                run.run,
                run.error.as_deref().unwrap_or_default()
            );
        }
        text.push_str(&self.conflicts());
        text.push_str(&self.refused());
        if let Some(found) = &self.comparison {
            text.push_str("\n## Regressions\n\n");
            if found.regressions.is_empty() {
                text.push_str("None.\n");
            }
            for regression in &found.regressions {
                let _ = writeln!(
                    text,
                    "- {}: {} {} (these runs {}, baseline {})",
                    regression.case,
                    regression.figure.name(),
                    regression.value,
                    span(regression.now),
                    span(regression.baseline)
                );
            }
            for case in &found.new_cases {
                let _ = writeln!(text, "\n{case} is not in the baseline.");
            }
        }
        text.push_str(&self.spread());
        text
    }

    /// What the runs were made with that the baseline was not, empty when nothing differs.
    fn differences(&self) -> String {
        let mut text = String::new();
        for line in self.comparison.iter().flat_map(|found| &found.changed) {
            let _ = writeln!(text, "- {line}");
        }
        if text.is_empty() {
            return text;
        }
        format!("## Differs from the baseline\n\n{text}\n")
    }

    /// For each case run more than once, how many runs passed and the figures that differ between them.
    fn spread(&self) -> String {
        let mut text = String::new();
        for (case, ranges) in self.baseline().cases {
            let runs: Vec<&RunResult> = self.runs.iter().filter(|run| run.case == case).collect();
            if runs.len() < 2 {
                continue;
            }
            let passed = runs.iter().filter(|run| run.passed).count();
            let differing: Vec<String> = ranges
                .iter()
                .filter(|(figure, range)| **figure != Figure::Passed && range.min < range.max)
                .map(|(figure, &range)| format!("{} {}", figure.name(), span(range)))
                .collect();
            let differing = if differing.is_empty() {
                "every figure the same".to_owned()
            } else {
                differing.join(", ")
            };
            let _ = writeln!(
                text,
                "- {case}: passed {passed} of {}; {differing}",
                runs.len()
            );
        }
        if text.is_empty() {
            return text;
        }
        format!("\n## Spread of the runs\n\n{text}")
    }

    /// The part of `summary.md` that says whether the runs meant to conflict did, empty when none was.
    fn conflicts(&self) -> String {
        let mut text = String::new();
        for run in &self.runs {
            let Some(conflicts) = &run.conflicts else {
                continue;
            };
            let happened = if conflicts.is_empty() {
                "no conflict happened".to_owned()
            } else {
                format!("a conflict happened: {}", conflicts.join("; "))
            };
            let _ = writeln!(text, "\n{} run {}: {happened}", run.case, run.run);
        }
        text
    }

    /// The part of `summary.md` with the `gh` commands the forge refused, empty when there were none.
    fn refused(&self) -> String {
        let mut text = String::new();
        for run in self.runs.iter().filter(|run| !run.refused.is_empty()) {
            let _ = writeln!(
                text,
                "\n`gh` commands the forge does not know, in {} run {}:\n",
                run.case, run.run
            );
            for line in &run.refused {
                let _ = writeln!(text, "- `{line}`");
            }
        }
        text
    }

    /// Writes the files into [`Report::folder`].
    pub(super) fn write(&self) -> Result<()> {
        let folder = Path::new(&self.folder);
        for run in &self.runs {
            let file = RunFile {
                run,
                headwork: &self.versions.headwork,
                claude: &self.versions.claude,
                config_hash: &self.versions.config_hash,
            };
            write_json(
                &folder.join(format!("{}-{}.json", run.case, run.run)),
                &file,
            )?;
        }
        let summary = folder.join("summary.md");
        std::fs::write(&summary, self.markdown())
            .with_context(|| format!("writing {}", summary.display()))
    }
}

fn span(range: Range) -> String {
    format!("{} to {}", range.min, range.max)
}

const fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn cell(lines: &[String]) -> String {
    if lines.is_empty() {
        "-".to_owned()
    } else {
        lines.join("; ").replace(['|', '\n', '\r'], " ")
    }
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let text = serde_json::to_string_pretty(value).context("serializing")?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

pub(super) fn read_baseline(path: &Path) -> Result<Baseline> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the baseline {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing the baseline {}", path.display()))
}

/// The folder of a checkout's `target` the results go to, apart from the eval homes, whose names it could be.
const RESULTS_DIR: &str = "headwork-eval-results";

/// Makes `<checkout>/target/headwork-eval-results/<UTC stamp>/`, with a number after the stamp when it is taken.
pub(super) fn results_folder(checkout: &Path) -> Result<PathBuf> {
    let root = checkout.join("target").join(RESULTS_DIR);
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let stamp = utc_seconds(now).replace(['-', ':'], "");
    let mut folder = root.join(&stamp);
    let mut next = 2;
    loop {
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                folder = root.join(format!("{stamp}-{next}"));
                next += 1;
            }
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", folder.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use headwork_core::eval::{Comparison, Regression};

    use super::*;

    type Fault = (&'static str, fn(&mut RunResult));

    fn passing() -> RunResult {
        let mut run = RunResult::failed("a", 1, "none", Duration::ZERO);
        run.error = None;
        run.ended = "done".to_owned();
        run.hidden_passed = true;
        run.hygiene = vec![Hygiene {
            name: "host".to_owned(),
            ok: true,
            detail: String::new(),
        }];
        run.settle_passed();
        run
    }

    fn report(runs: Vec<RunResult>, comparison: Option<Comparison>) -> Report {
        Report {
            folder: String::new(),
            versions: Versions::default(),
            runs,
            against: Against::Nothing,
            comparison,
        }
    }

    #[test]
    fn a_run_passes_only_when_nothing_is_wrong() {
        assert!(passing().passed, "all fine");
        let faults: [Fault; 5] = [
            ("mark", |run| run.marks.push("x".to_owned())),
            ("hygiene", |run| run.hygiene[0].ok = false),
            ("hidden", |run| run.hidden_passed = false),
            ("ended", |run| run.ended = "timeout".to_owned()),
            ("error", |run| run.error = Some("x".to_owned())),
        ];
        for (what, fault) in faults {
            let mut run = passing();
            fault(&mut run);
            run.settle_passed();
            assert!(!run.passed, "{what}");
            assert_eq!(run.figures[&Figure::Passed], 0.0, "{what}");
            assert!(!report(vec![passing(), run], None).ok(), "{what}");
        }
    }

    #[test]
    fn a_refused_gh_command_is_shown_and_fails_nothing_and_a_late_check_does() {
        let mut run = passing();
        run.refused.push("gh repo view".to_owned());
        run.settle_passed();
        assert!(run.passed, "a gap in the suite");
        let text = report(vec![run.clone()], None).markdown();
        assert!(text.contains("- `gh repo view`"), "{text}");
        run.add_hygiene(Hygiene {
            name: "session".to_owned(),
            ok: false,
            detail: "still runs".to_owned(),
        });
        assert!(!run.passed, "judged again");
        assert_eq!(run.figures[&Figure::HygieneFailures], 1.0, "counted");
    }

    #[test]
    fn a_failed_run_is_an_error_and_a_later_error_is_added() {
        let mut run = RunResult::failed("a", 1, "first", Duration::ZERO);
        assert_eq!(run.ended, "error", "ended");
        assert!(!run.passed, "failed");
        run.add_error("second");
        assert_eq!(run.error.as_deref(), Some("first; second"), "both");
        let mut run = passing();
        run.add_error("unread store");
        assert!(!run.passed, "judged again");
    }

    #[test]
    fn what_differs_comes_above_the_regressions_and_the_spread_is_shown() {
        let mut first = passing();
        first.figures.insert(Figure::Asks, 1.0);
        let mut second = passing();
        second.run = 2;
        second.figures.insert(Figure::Asks, 2.0);
        let comparison = Comparison {
            changed: vec!["model: baseline `a`, now `b`".to_owned()],
            regressions: vec![Regression {
                case: "a".to_owned(),
                figure: Figure::Asks,
                value: 2.0,
                now: Range { min: 1.0, max: 2.0 },
                baseline: Range { min: 0.0, max: 1.0 },
            }],
            ..Comparison::default()
        };
        let mut found = report(vec![first, second], Some(comparison));
        found.against = Against::Release {
            tag: "v2027.01.01.1".to_owned(),
            path: "b.json".to_owned(),
        };
        let text = found.markdown();
        let at = |what: &str| text.find(what).unwrap_or(usize::MAX);
        assert!(at("release v2027.01.01.1") < at("## Differs"), "{text}");
        assert!(at("- model: baseline `a`") < at("## Regressions"), "{text}");
        assert!(
            text.contains("- a: asks 2 (these runs 1 to 2, baseline 0 to 1)"),
            "{text}"
        );
        assert!(text.contains("- a: passed 2 of 2; asks 1 to 2"), "{text}");
    }

    #[test]
    fn a_run_with_an_error_or_ended_in_one_could_not_be_played() {
        let mut run = passing();
        assert!(!run.could_not_be_played(), "played");
        run.add_error("unread store");
        assert!(run.could_not_be_played(), "an error");
        let mut run = passing();
        run.ended = "error".to_owned();
        assert!(run.could_not_be_played(), "ended in one");
    }

    #[test]
    fn a_run_is_suspect_when_unplayed_or_failed_without_getting_done() {
        assert!(!passing().is_suspect(), "passed");
        for ended in ["done", "cancelled", "blocked", "timeout", "error"] {
            let mut run = passing();
            run.ended = ended.to_owned();
            run.hidden_passed = false;
            run.settle_passed();
            assert_eq!(run.is_suspect(), ended != "done", "{ended}");
        }
        let mut run = passing();
        run.add_error("unread store");
        assert!(run.is_suspect(), "done, but not all of it was judged");
    }

    #[test]
    fn a_regression_makes_the_report_not_ok() {
        assert!(
            report(vec![passing()], Some(Comparison::default())).ok(),
            "none"
        );
        let comparison = Comparison {
            regressions: vec![Regression {
                case: "a".to_owned(),
                figure: Figure::Asks,
                value: 1.0,
                now: Range { min: 0.0, max: 1.0 },
                baseline: Range { min: 0.0, max: 0.0 },
            }],
            ..Comparison::default()
        };
        assert!(!report(vec![passing()], Some(comparison)).ok(), "regressed");
    }
}
