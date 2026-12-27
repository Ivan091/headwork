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
use uuid::Uuid;

use super::report::{self, Report, RunResult};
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

/// Moves an earlier download of `asset` in `folder` out of the way, so that a process still running it does not stop the
/// next one from being written, and removes those moved aside before that nothing holds any more.
fn set_aside(folder: &Path, asset: &str) -> Result<()> {
    let program = folder.join(asset);
    if !program.is_file() {
        return Ok(());
    }
    let reading = || format!("reading {}", folder.display());
    for entry in std::fs::read_dir(folder).with_context(reading)? {
        let path = entry.with_context(reading)?.path();
        if path.extension().is_some_and(|extension| extension == "old") {
            drop(std::fs::remove_file(path));
        }
    }
    let aside = folder.join(format!("{asset}.{}.old", Uuid::new_v4().simple()));
    std::fs::rename(&program, &aside)
        .with_context(|| format!("moving the earlier {} aside", program.display()))
}

/// Fails, keeping the runs aside, when one of them is suspect; an earlier baseline of the release stays.
fn refuse_suspects(home: &Path, tag: Version, report: &Report) -> Result<()> {
    let suspects: Vec<String> = report
        .runs
        .iter()
        .filter(|run| run.is_suspect())
        .map(suspicion)
        .collect();
    if suspects.is_empty() {
        return Ok(());
    }
    let rejected = baselines::reject(home, tag, report)?;
    bail!(
        "no baseline was stored for {}: {}. The runs are kept in {}; move it to {} to accept them all the same. The results \
         are in {}",
        tag.tag(),
        suspects.join("; "),
        rejected.display(),
        baselines::path_of(home, tag).display(),
        report.folder
    );
}

fn suspicion(run: &RunResult) -> String {
    let what = if run.could_not_be_played() {
        format!(
            "could not be played ({})",
            run.error.as_deref().unwrap_or_default()
        )
    } else {
        format!("did not pass and ended `{}`", run.ended)
    };
    format!("{} run {} {what}", run.case, run.run)
}

/// Plays the suite of `checkout` with a release's own program and stores the result as that release's baseline.
///
/// The program is downloaded and asked for the live tier first. What the run is about to pay for is written to `said`.
/// Returns the report and where the baseline went.
///
/// # Errors
///
/// Fails, before anything is paid, when the case list is wrong, the release cannot be fetched or has another hash, its
/// program has no live tier or the stored baseline holds more cases; after the runs, when one could not be played or failed
/// without getting done, and then no baseline is stored: the runs are kept as `<tag>.rejected.json`.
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
    set_aside(&folder, run.asset)?;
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
    refuse_suspects(run.home, run.tag, &report)?;
    let stored = baselines::store(run.home, run.tag, &report.baseline())?;
    Ok((report, stored))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use headwork_core::eval::{Baseline, Figures, Versions};

    use super::*;
    use crate::test_tmp::tempdir;

    #[test]
    fn an_earlier_download_is_moved_aside_and_older_ones_removed() {
        let dir = tempdir();
        let folder = dir.path();
        set_aside(folder, "program").unwrap();
        let held = || -> Vec<String> {
            std::fs::read_dir(folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        };
        for text in ["first", "second"] {
            std::fs::write(folder.join("program"), text).unwrap();
            set_aside(folder, "program").unwrap();
            let names = held();
            assert_eq!(names.len(), 1, "{names:?}");
            let kept = std::fs::read_to_string(folder.join(&names[0])).unwrap();
            assert_eq!(kept, text, "moved, not the earlier one");
        }
    }

    #[test]
    fn a_stored_baseline_is_replaced_only_by_runs_of_all_its_cases() {
        let dir = tempdir();
        let tag = Version::from_tag("v2027.01.09.1").unwrap();
        let stored = baselines::path_of(dir.path(), tag);
        let cases =
            |names: &[&str]| -> Vec<String> { names.iter().map(|&name| name.to_owned()).collect() };
        refuse_to_drop(&stored, &cases(&["a"])).unwrap();
        let figures = Figures::new();
        let held = Baseline::of(Versions::default(), [("a", &figures), ("b", &figures)]);
        baselines::store(dir.path(), tag, &held).unwrap();
        let refused = refuse_to_drop(&stored, &cases(&["a", "c"])).unwrap_err();
        let refused = format!("{refused:#}");
        assert!(refused.contains("would drop (b)"), "{refused}");
        refuse_to_drop(&stored, &cases(&["a", "b"])).unwrap();
        refuse_to_drop(&stored, &cases(&["a", "b", "c"])).unwrap();
    }
}
