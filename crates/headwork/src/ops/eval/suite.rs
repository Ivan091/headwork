//! `headwork eval run`: every case, `-k` times, then the report and the baseline.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_core::eval::{Versions, compare};

use super::baselines;
use super::case;
use super::harness::Harness;
use super::live::{self, Live};
use super::report::{self, Report, RunResult};
use super::run::{self, Player, Setup};
use super::versions::{config_dir, config_hash};

/// Which claude plays the sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tier {
    /// The fake claude, from the case's script.
    #[default]
    Fake,
    /// The real one, which costs money.
    Live,
}

/// The claude of the fake tier.
const FAKE: &str = "fake";

/// What `eval run` was asked for.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Which claude plays the sessions.
    pub tier: Tier,
    /// Only these cases; all when empty.
    pub cases: Vec<String>,
    /// The headwork under test; this program when absent.
    pub binary: Option<PathBuf>,
    /// The fake claude; the one beside this program when absent.
    pub fake_claude: Option<PathBuf>,
    /// Runs of each case.
    pub runs: u32,
    /// The baseline to compare with.
    pub baseline: Option<PathBuf>,
    /// Where to save these runs as a baseline.
    pub save_baseline: Option<PathBuf>,
    /// The headwork home whose stored baselines a live run with no `baseline` compares with.
    pub stored: Option<PathBuf>,
}

fn program(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).with_context(|| format!("resolving {}", path.display()))
}

fn fake_claude(given: Option<&Path>, own: &Path) -> Result<PathBuf> {
    let path = match given {
        Some(path) => program(path)?,
        None => own.with_file_name(format!("fake-claude{}", std::env::consts::EXE_SUFFIX)),
    };
    if !path.is_file() {
        bail!(
            "there is no fake claude at {}: build it with `cargo build -p headwork-eval`, or name it with `--fake-claude`",
            path.display()
        );
    }
    Ok(path)
}

/// Says what a paid run is about to start.
fn announce(said: &mut impl Write, cases: usize, runs: u32) -> Result<()> {
    let paid = u64::try_from(cases)
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::from(runs));
    writeln!(
        said,
        "live tier: {cases} cases, {runs} runs of each, {paid} paid runs; starting"
    )
    .and_then(|()| said.flush())
    .context("saying what the run pays for")
}

/// Plays each of `cases` `runs` times, at least once; the live tier says what it pays for before the first one.
fn play_all<C>(
    tier: Tier,
    cases: &[C],
    runs: u32,
    said: &mut impl Write,
    mut play: impl FnMut(&C, u32) -> RunResult,
) -> Result<Vec<RunResult>> {
    let runs = runs.max(1);
    if tier == Tier::Live {
        announce(said, cases.len(), runs)?;
    }
    Ok(cases
        .iter()
        .flat_map(|case| (1..=runs).map(move |n| (case, n)))
        .map(|(case, n)| play(case, n))
        .collect())
}

/// Runs the cases of `checkout`, writes the report under its `target/headwork-eval-results/` and returns it.
///
/// The live tier writes how many cases and runs it pays for to `said` before the first one starts.
///
/// # Errors
///
/// Fails when there is no case, the live tier has no login token, a case cannot be read, a program or the baseline is
/// missing, or a file cannot be written.
/// A run that cannot be played is a failed result, not an error.
pub fn suite(checkout: &Path, options: &Options, said: &mut impl Write) -> Result<Report> {
    if options.tier == Tier::Live && options.fake_claude.is_some() {
        bail!(
            "`--fake-claude` is of the fake tier: the live tier runs the real `claude`, so give one of the two"
        );
    }
    let own = std::env::current_exe().context("finding the headwork program")?;
    let cases = case::load(checkout, &options.cases, options.tier)?;
    let binary = options
        .binary
        .as_deref()
        .map_or_else(|| Ok(own.clone()), program)?;
    let player = match options.tier {
        Tier::Fake => Player::Fake(fake_claude(options.fake_claude.as_deref(), &own)?),
        Tier::Live => Player::Live(Live::new(config_dir(), &binary)?),
    };
    let claude = match options.tier {
        Tier::Fake => FAKE.to_owned(),
        Tier::Live => live::claude_version()?,
    };
    let (against, baseline) = baselines::choose(
        options.tier,
        options.baseline.as_deref(),
        options.stored.as_deref(),
    )?;
    let harness = Harness::new(&binary, checkout);
    let headwork = harness.run(&["--version"])?.trim().to_owned();
    let config_hash = match config_dir() {
        Some(dir) => config_hash(&dir)?,
        None => String::new(),
    };
    let setup = Setup {
        harness,
        checkout: checkout.to_owned(),
        player,
    };
    let folder = report::results_folder(checkout)?;
    let runs = play_all(options.tier, &cases, options.runs, said, |case, n| {
        run::run(&setup, case, n)
    })?;
    let mut models: Vec<String> = runs.iter().flat_map(|run| run.models.clone()).collect();
    models.sort();
    models.dedup();
    let mut found = Report {
        folder: super::super::slashed(&folder),
        versions: Versions {
            headwork,
            claude,
            models,
            config_hash,
        },
        runs,
        against,
        comparison: None,
    };
    let current = found.baseline();
    found.comparison = baseline.map(|baseline| compare(&baseline, &current));
    found.write()?;
    if let Some(path) = &options.save_baseline {
        report::write_json(path, &current)?;
    }
    Ok(found)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn the_live_tier_takes_no_fake_claude() {
        let dir = tempdir();
        let options = Options {
            tier: Tier::Live,
            fake_claude: Some(PathBuf::from("fake-claude")),
            ..Options::default()
        };
        let refused = suite(dir.path(), &options, &mut Vec::new()).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("--fake-claude"), "{refused}");
    }

    /// What was said, readable while the suite still writes to it.
    #[derive(Clone, Default)]
    struct Said(Rc<RefCell<Vec<u8>>>);

    impl Said {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    impl Write for Said {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_paid_suite_says_its_cases_and_runs_before_the_first_one() {
        for (tier, runs, expected) in [
            (Tier::Live, 3, "2 cases, 3 runs of each, 6 paid runs"),
            (Tier::Live, 0, "2 cases, 1 runs of each, 2 paid runs"),
            (Tier::Fake, 3, ""),
        ] {
            let said = Said::default();
            let mut heard = Vec::new();
            let played = play_all(tier, &["a", "b"], runs, &mut said.clone(), |case, n| {
                heard.push(said.text());
                RunResult::failed(case, n, "not played", Duration::ZERO)
            })
            .unwrap();
            assert_eq!(played.len(), heard.len(), "{tier:?}");
            assert_eq!(
                played.len(),
                2 * usize::try_from(runs.max(1)).unwrap(),
                "{tier:?}"
            );
            assert!(heard[0].contains(expected), "{tier:?}: {}", heard[0]);
            assert_eq!(heard[0].is_empty(), expected.is_empty(), "{tier:?}");
            assert_eq!(said.text(), heard[0], "said once");
        }
    }
}
