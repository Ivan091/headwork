//! `headwork eval baseline`: the suite played by a release's own program, stored as that release's baseline.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use headwork_adapters::release::ReleaseSource;
use headwork_adapters::runtime::{ENV_ROLE, ENV_SESSION};
use headwork_adapters::timed;
use headwork_core::update::Version;

use super::report::{self, Report};
use super::suite::{Options, Tier, suite};
use super::{baselines, case};
use crate::home::HOME_VAR;
use crate::ops::update::fetch_release;

/// What a program with a live eval tier answers to `eval support`; a release without the tier does not know the command.
pub const SUPPORT: &str = "live-tier 1";

/// The folder of a headwork home the programs of releases under test are downloaded to, apart from the installed build
/// and its updates.
const RELEASES_DIR: &str = "eval-releases";

/// How long `eval support` may take.
const SUPPORT_TIMEOUT: Duration = Duration::from_secs(60);

/// What `eval baseline` was asked for.
#[derive(Debug, Clone)]
pub struct ReleaseRun<'a> {
    /// Where the release is taken from.
    pub releases: &'a dyn ReleaseSource,
    /// The repository headwork is released from, `owner/name`.
    pub repo: &'a str,
    /// The file name of this system's program in a release.
    pub asset: &'a str,
    /// The headwork home the program and the baseline are kept in.
    pub home: &'a Path,
    /// The release.
    pub tag: Version,
    /// Only these cases; all when empty.
    pub cases: Vec<String>,
    /// Runs of each case.
    pub runs: u32,
    /// Which claude plays the sessions; the command line always asks for the live one.
    pub tier: Tier,
    /// The fake claude of the fake tier.
    pub fake_claude: Option<PathBuf>,
}

/// Fails unless `program` says it has a live eval tier. It is asked over an empty home of its own.
fn ask_support(program: &Path, scratch: &Path, tag: &str) -> Result<()> {
    std::fs::create_dir_all(scratch).with_context(|| format!("creating {}", scratch.display()))?;
    let mut command = Command::new(program);
    command
        .args(["eval", "support"])
        .current_dir(scratch)
        .env(HOME_VAR, scratch)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE);
    let ran = timed::run(&mut command, SUPPORT_TIMEOUT)
        .with_context(|| format!("asking the program of {tag} for live eval support"))?;
    if !ran.success() || ran.stdout.trim() != SUPPORT {
        bail!(
            "release {tag} has no live eval support: its program does not answer `headwork eval support`, so nothing was run \
             and nothing was paid. Name a later release. It said: {}",
            ran.printed().lines().next().unwrap_or_default()
        );
    }
    Ok(())
}

/// Fails when the stored baseline holds cases these runs would drop.
fn refuse_to_drop(stored: &Path, cases: &[String]) -> Result<()> {
    if !stored.is_file() {
        return Ok(());
    }
    let dropped: Vec<String> = report::read_baseline(stored)?
        .cases
        .into_keys()
        .filter(|case| !cases.contains(case))
        .collect();
    if !dropped.is_empty() {
        bail!(
            "{} holds cases this run would drop ({}): run them too, or remove the file first",
            stored.display(),
            dropped.join(", ")
        );
    }
    Ok(())
}

/// Plays the suite of `checkout` with a release's own program and stores the result as that release's baseline.
///
/// The program is downloaded and asked for the live tier first. What the run is about to pay for is written to `said`.
/// Returns the report and where the baseline went.
///
/// # Errors
///
/// Fails, before anything is paid, when the case list is wrong, the release cannot be fetched or has another hash, its
/// program has no live tier or the stored baseline holds more cases; after the runs, when one could not be played, and then
/// nothing is stored.
pub fn baseline(
    checkout: &Path,
    run: &ReleaseRun<'_>,
    said: &mut impl Write,
) -> Result<(Report, PathBuf)> {
    let tag = run.tag.tag();
    let cases: Vec<String> = case::load(checkout, &run.cases, run.tier)?
        .into_iter()
        .map(|case| case.name)
        .collect();
    refuse_to_drop(&baselines::path_of(run.home, run.tag), &cases)?;
    let folder = run.home.join(RELEASES_DIR).join(&tag);
    let program = fetch_release(run.releases, run.repo, &tag, run.asset, &folder)?;
    ask_support(&program, &folder.join("probe"), &tag)?;
    let report = suite(
        checkout,
        &Options {
            tier: run.tier,
            cases: run.cases.clone(),
            binary: Some(program),
            fake_claude: run.fake_claude.clone(),
            runs: run.runs,
            baseline: None,
            save_baseline: None,
            stored: None,
        },
        said,
    )?;
    if let Some(broken) = report.runs.iter().find(|run| run.ended == "error") {
        bail!(
            "{} run {} could not be played, so no baseline was stored; the results are in {}: {}",
            broken.case,
            broken.run,
            report.folder,
            broken.error.as_deref().unwrap_or_default()
        );
    }
    let stored = baselines::store(run.home, run.tag, &report.baseline())?;
    Ok((report, stored))
}
