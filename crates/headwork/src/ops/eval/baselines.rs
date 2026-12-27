//! The baselines stored per release in a headwork home, and which one a run is compared with.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use headwork_core::eval::Baseline;
use headwork_core::update::Version;
use serde::Serialize;

use super::report::{self, Against, Report};
use super::suite::Tier;

/// The folder of a headwork home the stored baselines are in, one `<tag>.json` for each release.
const BASELINES_DIR: &str = "eval-baselines";

/// Where the baseline of the release `tag` is stored under the headwork home `home`.
pub(super) fn path_of(home: &Path, tag: Version) -> PathBuf {
    home.join(BASELINES_DIR).join(format!("{}.json", tag.tag()))
}

/// Stores `baseline` as the one of the release `tag`, replacing an earlier one whole.
pub(super) fn store(home: &Path, tag: Version, baseline: &Baseline) -> Result<PathBuf> {
    let path = path_of(home, tag);
    let text = serde_json::to_string_pretty(baseline).context("serializing the baseline")?;
    super::run::write_whole(&path, &text)?;
    Ok(path)
}

/// The runs of a release that did not become its baseline. It reads as a baseline, so moving it over the release's own
/// file accepts it.
#[derive(Serialize)]
struct Rejected<'a> {
    #[serde(flatten)]
    baseline: Baseline,
    report: &'a Report,
}

/// Keeps `report` beside the baselines as `<tag>.rejected.json`, which no run is compared with.
pub(super) fn reject(home: &Path, tag: Version, report: &Report) -> Result<PathBuf> {
    let path = home
        .join(BASELINES_DIR)
        .join(format!("{}.rejected.json", tag.tag()));
    let rejected = Rejected {
        baseline: report.baseline(),
        report,
    };
    let text = serde_json::to_string_pretty(&rejected).context("serializing the rejected runs")?;
    super::run::write_whole(&path, &text)?;
    Ok(path)
}

/// The newest release with a stored baseline under `home`, and its file.
fn newest(home: &Path) -> Result<Option<(Version, PathBuf)>> {
    let folder = home.join(BASELINES_DIR);
    let reading = || format!("reading {}", folder.display());
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(reading),
    };
    let mut newest = None;
    for entry in entries {
        let path = entry.with_context(reading)?.path();
        let tag = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(Version::from_tag);
        if let Some(tag) = tag
            && newest.as_ref().is_none_or(|(best, _)| tag > *best)
        {
            newest = Some((tag, path));
        }
    }
    Ok(newest)
}

/// What a run of `tier` is compared with: the file `explicit`, else in the live tier the newest stored baseline of
/// `home`. It is read before any run, so a broken file costs nothing.
pub(super) fn choose(
    tier: Tier,
    explicit: Option<&Path>,
    home: Option<&Path>,
) -> Result<(Against, Option<Baseline>)> {
    if let Some(path) = explicit {
        let against = Against::File {
            path: super::super::slashed(path),
        };
        return Ok((against, Some(report::read_baseline(path)?)));
    }
    let Some(home) = home.filter(|_| tier == Tier::Live) else {
        return Ok((Against::Nothing, None));
    };
    let Some((tag, path)) = newest(home)? else {
        return Ok((Against::NoneStored, None));
    };
    let against = Against::Release {
        tag: tag.tag(),
        path: super::super::slashed(&path),
    };
    Ok((against, Some(report::read_baseline(&path)?)))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use headwork_core::eval::Versions;

    use super::*;
    use crate::test_tmp::tempdir;

    fn made(headwork: &str) -> Baseline {
        let versions = Versions {
            headwork: headwork.to_owned(),
            ..Versions::default()
        };
        Baseline::of(versions, [])
    }

    fn tag(text: &str) -> Version {
        Version::from_tag(text).unwrap()
    }

    #[test]
    fn rejected_runs_are_compared_with_only_once_moved_over_the_baseline() {
        let dir = tempdir();
        let home = dir.path();
        store(home, tag("v2027.01.09.1"), &made("good")).unwrap();
        let report = Report {
            folder: "results".to_owned(),
            versions: Versions {
                headwork: "suspect".to_owned(),
                ..Versions::default()
            },
            runs: Vec::new(),
            against: Against::Nothing,
            comparison: None,
        };
        let newer = tag("v2027.01.10.1");
        let rejected = reject(home, newer, &report).unwrap();
        let (_, path) = newest(home).unwrap().unwrap();
        assert_eq!(path, path_of(home, tag("v2027.01.09.1")), "ignored");
        let text = std::fs::read_to_string(&rejected).unwrap();
        let whole: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(whole["report"]["folder"], "results", "the whole report");
        std::fs::rename(&rejected, path_of(home, newer)).unwrap();
        let (found, path) = newest(home).unwrap().unwrap();
        assert_eq!(found, newer, "accepted");
        let read = report::read_baseline(&path).unwrap();
        assert_eq!(read, report.baseline(), "reads as a baseline");
    }

    #[test]
    fn a_live_run_takes_the_newest_stored_release_unless_a_file_is_named() {
        let dir = tempdir();
        let chosen = |tier, explicit| choose(tier, explicit, Some(dir.path())).unwrap();
        assert_eq!(chosen(Tier::Live, None).0, Against::NoneStored, "none yet");
        for name in ["v2027.01.09.1", "v2027.01.10.2", "v2027.01.10.1"] {
            store(dir.path(), tag(name), &made(name)).unwrap();
        }
        std::fs::write(dir.path().join(BASELINES_DIR).join("notes.json"), "x").unwrap();
        let (against, baseline) = chosen(Tier::Live, None);
        assert!(
            matches!(&against, Against::Release { tag, .. } if tag == "v2027.01.10.2"),
            "{against:?}"
        );
        assert_eq!(baseline.unwrap().versions.headwork, "v2027.01.10.2", "read");
        assert_eq!(chosen(Tier::Fake, None).0, Against::Nothing, "fake tier");
        let file = path_of(dir.path(), tag("v2027.01.09.1"));
        let (against, baseline) = chosen(Tier::Live, Some(file.as_path()));
        assert!(matches!(against, Against::File { .. }), "{against:?}");
        assert_eq!(baseline.unwrap().versions.headwork, "v2027.01.09.1", "wins");
    }
}
