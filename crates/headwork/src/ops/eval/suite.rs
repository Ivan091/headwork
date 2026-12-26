//! `headwork eval run`: every case, `-k` times, then the report and the baseline.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use headwork_core::eval::{Versions, compare};

use super::case;
use super::harness::Harness;
use super::report::{self, Report};
use super::run::{self, Setup};
use super::versions::{config_dir, config_hash};

/// The claude of the fake tier.
const FAKE: &str = "fake";

/// What `eval run` was asked for.
#[derive(Debug, Clone, Default)]
pub struct Options {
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

/// Runs the cases of `checkout`, writes the report under its `target/headwork-eval-results/` and returns it.
///
/// # Errors
///
/// Fails when there is no case, a case cannot be read, a program or the baseline is missing, or a file cannot be written.
/// A run that cannot be played is a failed result, not an error.
pub fn suite(checkout: &Path, options: &Options) -> Result<Report> {
    let own = std::env::current_exe().context("finding the headwork program")?;
    let cases = case::load(checkout, &options.cases)?;
    let binary = options
        .binary
        .as_deref()
        .map_or_else(|| Ok(own.clone()), program)?;
    let fake_claude = fake_claude(options.fake_claude.as_deref(), &own)?;
    let baseline = options
        .baseline
        .as_deref()
        .map(report::read_baseline)
        .transpose()?;
    let harness = Harness::new(&binary, checkout);
    let headwork = harness.run(&["--version"])?.trim().to_owned();
    let config_hash = match config_dir() {
        Some(dir) => config_hash(&dir)?,
        None => String::new(),
    };
    let setup = Setup {
        harness,
        checkout: checkout.to_owned(),
        fake_claude,
    };
    let folder = report::results_folder(checkout)?;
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
            claude: FAKE.to_owned(),
            models,
            config_hash,
        },
        runs,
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
