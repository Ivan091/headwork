//! `headwork eval run`: every case, `-k` times, then the report and the baseline.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_core::eval::{Versions, compare};

use super::baselines;
use super::case;
use super::harness::Harness;
use super::live::{self, Live};
use super::report::{self, Report};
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
    if options.tier == Tier::Live {
        announce(said, cases.len(), options.runs.max(1))?;
    }
    let mut runs = Vec::new();
    for case in &cases {
        for n in 1..=options.runs.max(1) {
            runs.push(run::run(&setup, case, n));
        }
    }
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

    #[test]
    fn a_paid_run_says_its_cases_and_runs() {
        let mut said = Vec::new();
        announce(&mut said, 8, 3).unwrap();
        let said = String::from_utf8(said).unwrap();
        assert!(
            said.contains("8 cases, 3 runs of each, 24 paid runs"),
            "{said}"
        );
    }
}
