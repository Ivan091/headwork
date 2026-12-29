//! `headwork update` against a temporary home, fake releases, fake builds and a fake clock: no network.
//!
//! A fake "program" is a text file whose first line is what its `--version` prints; the fake builds read it, and a
//! file holding `smoke-fail` fails its doctor.

#![expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]

mod common;

use common::git;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use headwork::home::Home;
use headwork::ops::install::program_name;
use headwork::ops::tick_lock::{self, Acquired};
use headwork::ops::update::{
    Builds, Clock, Forward, PENDING_FILE, RestoreStore, STATE_FILE, Started, ThisBuild,
    TriggeredBy, UpdateEnv, UpdateLock, UpdateOptions, UpdateReport, UpdateStarter, UpdateState,
    after, ask_args, doctor_summary, expected_hash, forward_checkout, prune, trigger, update,
};
use headwork_adapters::disk::FakeDisks;
use headwork_adapters::host::fake::FakeHost;
use headwork_adapters::release::{Asset, FakeReleases, ReleaseError, ReleaseInfo, SUMS_NAME};
use headwork_core::update::{FailureKind, Version, parse_utc};
use headwork_core::{Actor, Config, MachineMode};
use headwork_store::{EventFilter, MIGRATIONS, Store};
use sha2::{Digest, Sha256};

const ASSET: &str = "headwork-test-asset";
const GIB: u64 = 1024 * 1024 * 1024;

/// A release and the files its assets point at, as `(url, bytes)`.
type Published = (ReleaseInfo, Vec<(String, Vec<u8>)>);

const fn schema() -> usize {
    MIGRATIONS.len()
}

fn line(version: &str, commit: &str) -> String {
    format!("headwork {version} ({commit}, schema {})", schema())
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in &Sha256::digest(bytes) {
        let _infallible: std::fmt::Result =
            std::fmt::Write::write_fmt(&mut text, format_args!("{byte:02x}"));
    }
    text
}

/// A release whose program prints `program` and whose `SHA256SUMS` says `sums_for` hashes to it (the program itself
/// when `None`).
fn release_files(
    tag: &str,
    published_at: &str,
    program: &str,
    sums_for: Option<&str>,
) -> Published {
    let asset_url = format!("https://example.test/{tag}/{ASSET}");
    let sums_url = format!("https://example.test/{tag}/{SUMS_NAME}");
    let hashed = sums_for.unwrap_or(program);
    let sums = format!(
        "{}  {ASSET}\n{}  other-file\n",
        hex(hashed.as_bytes()),
        hex(b"x")
    );
    let release = ReleaseInfo {
        tag: tag.to_owned(),
        published_at: published_at.to_owned(),
        assets: vec![
            Asset {
                name: ASSET.to_owned(),
                url: asset_url.clone(),
            },
            Asset {
                name: SUMS_NAME.to_owned(),
                url: sums_url.clone(),
            },
        ],
    };
    let files = vec![
        (asset_url, program.as_bytes().to_vec()),
        (sums_url, sums.into_bytes()),
    ];
    (release, files)
}

fn publish(releases: &FakeReleases, tag: &str, published_at: &str, program: &str) {
    let (release, files) = release_files(tag, published_at, program, None);
    releases.publish(release, files);
}

#[derive(Debug, Default)]
struct FakeBuilds {
    started: RefCell<Vec<(PathBuf, Vec<String>)>>,
    doctors: RefCell<Vec<(PathBuf, bool, bool)>>,
}

impl Builds for FakeBuilds {
    fn version(&self, program: &Path) -> Result<String> {
        let text = std::fs::read_to_string(program)?;
        Ok(text.lines().next().unwrap_or_default().to_owned())
    }

    fn doctor(&self, program: &Path, home: &Path) -> Result<Vec<(String, String)>> {
        self.doctors.borrow_mut().push((
            program.to_owned(),
            home.join("config.toml").is_file(),
            home.join("state.db").is_file(),
        ));
        let text = std::fs::read_to_string(program)?;
        let store = if text.contains("smoke-fail") {
            "fail"
        } else {
            "ok"
        };
        Ok(vec![
            ("gh".to_owned(), "fail".to_owned()),
            ("store".to_owned(), store.to_owned()),
        ])
    }

    fn start(&self, program: &Path, args: &[String]) -> Result<Started> {
        self.started
            .borrow_mut()
            .push((program.to_owned(), args.to_vec()));
        Ok(Started {
            pid: 4242,
            note: None,
        })
    }
}

/// A clock that moves only when slept on, and publishes one release at its first sleep.
#[derive(Debug)]
struct FakeClock<'a> {
    now: Cell<u64>,
    releases: &'a FakeReleases,
    on_sleep: RefCell<Option<Published>>,
    sleeps: Cell<u32>,
}

impl<'a> FakeClock<'a> {
    fn new(releases: &'a FakeReleases) -> Self {
        Self {
            now: Cell::new(parse_utc("2026-11-22T12:00:00Z").unwrap()),
            releases,
            on_sleep: RefCell::new(None),
            sleeps: Cell::new(0),
        }
    }

    fn advance(&self, minutes: u64) {
        self.now.set(self.now.get() + minutes * 60_000);
    }
}

impl Clock for FakeClock<'_> {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }

    fn sleep(&self, duration: Duration) {
        self.sleeps.set(self.sleeps.get() + 1);
        self.now
            .set(self.now.get() + u64::try_from(duration.as_millis()).unwrap());
        if let Some((release, files)) = self.on_sleep.borrow_mut().take() {
            self.releases.publish(release, files);
        }
    }
}

struct Rig {
    home: Home,
    bin: PathBuf,
    main: PathBuf,
    config: Config,
    releases: FakeReleases,
    builds: FakeBuilds,
    disks: FakeDisks,
    host: FakeHost,
    /// Declared last so it drops last: the folder cannot be removed while the fields above still hold files open.
    _dir: common::TestDir,
}

fn config_text(enabled: bool, main: &Path) -> String {
    format!(
        "[machine]\n\n[update]\nenabled = {enabled}\n\n[project.headwork]\nmain = \"{}\"\n\
         worktree_new = \"builtin\"\nworktree_remove = \"builtin\"\nworktree_path = \"{{main}}-{{slug}}\"\n\
         deliver = \"pr\"\nmerge = \"human\"\nallowed_repos = [\"Ivan091/headwork\"]\n",
        main.display().to_string().replace('\\', "/")
    )
}

impl Rig {
    fn new(installed: &str) -> Self {
        Self::with(installed, true)
    }

    fn with(installed: &str, enabled: bool) -> Self {
        let dir = common::tempdir();
        let root = dir.path().join("home");
        let bin = dir.path().join("bin");
        let main = dir.path().join("main");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&main).unwrap();
        let text = config_text(enabled, &main);
        std::fs::write(root.join("config.toml"), &text).unwrap();
        std::fs::write(bin.join(program_name()), format!("{installed}\n")).unwrap();
        let home = Home::at(Some(root))
            .unwrap()
            .with_claude_json(dir.path().join(".claude.json"))
            .with_claude_dir(dir.path().join(".claude"));
        let config = Config::parse_tuned(&text, "test").unwrap();
        let disks = FakeDisks::new();
        disks.set(home.root(), 100 * GIB);
        Self {
            _dir: dir,
            home,
            bin,
            main,
            config,
            releases: FakeReleases::new(),
            builds: FakeBuilds::default(),
            disks,
            host: FakeHost::new(),
        }
    }

    fn env<'a>(&'a self, clock: &'a FakeClock<'a>) -> UpdateEnv<'a> {
        UpdateEnv {
            home: &self.home,
            config: &self.config,
            releases: &self.releases,
            builds: &self.builds,
            disks: &self.disks,
            clock,
            install_dir: &self.bin,
            asset: ASSET,
            actor: Actor::User,
            host: Some(&self.host),
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "each test builds its options in the call"
    )]
    fn run(&self, clock: &FakeClock<'_>, opts: UpdateOptions) -> UpdateReport {
        update(&self.env(clock), &opts).unwrap()
    }

    fn installed(&self) -> String {
        std::fs::read_to_string(self.bin.join(program_name()))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        let store = Store::open(&self.home.root().join("state.db")).unwrap();
        store
            .events(EventFilter {
                task: None,
                limit: u32::MAX,
            })
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.data)
            .collect()
    }

    fn state(&self) -> UpdateState {
        UpdateState::load(&self.home)
    }

    fn notified(&self) -> Vec<String> {
        self.host
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("notify "))
            .collect()
    }

    fn findings(&self, kind: &str) -> Vec<String> {
        self.events(kind)
            .into_iter()
            .filter(|data| data["rule"] == "update-failed")
            .map(|data| data["key"].as_str().unwrap_or_default().to_owned())
            .collect()
    }
}

fn plain() -> UpdateOptions {
    UpdateOptions::default()
}

#[test]
fn the_newest_release_installed_is_up_to_date_and_asks_with_its_etag() {
    let rig = Rig::new(&line("0.1.6", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "aaa111"),
    );
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::UpToDate { newest: Some(newest), .. } if newest == "v0.1.6"),
        "{report:?}"
    );
    let state = rig.state();
    assert_eq!(
        state.etag.as_deref(),
        Some("\"v0.1.6\""),
        "the etag is kept"
    );
    assert!(state.last_poll.is_some(), "the poll is recorded");
    let again = rig.run(&clock, plain());
    assert!(
        matches!(&again, UpdateReport::UpToDate { newest: Some(newest), .. } if newest == "v0.1.6"),
        "a 304 uses the release kept: {again:?}"
    );
    assert!(rig.releases.downloads().is_empty(), "nothing downloaded");
    assert!(rig.builds.started.borrow().is_empty(), "nothing started");
}

#[test]
fn a_newer_release_is_checked_smoke_tested_installed_and_handed_over() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    let new = line("0.1.6", "bbb222");
    publish(&rig.releases, "v0.1.6", "2026-11-22T11:00:00Z", &new);
    let report = rig.run(&clock, plain());
    let UpdateReport::Installed {
        tag,
        from,
        to,
        handed_over,
        ..
    } = &report
    else {
        unreachable!("installed: {report:?}")
    };
    assert_eq!(tag, "v0.1.6", "tag");
    assert_eq!(
        from,
        &format!("0.1.5 (aaa111, schema {})", schema()),
        "from"
    );
    assert_eq!(to, &format!("0.1.6 (bbb222, schema {})", schema()), "to");
    assert_eq!(
        handed_over.as_ref().map(|started| started.pid),
        Some(4242),
        "handed over"
    );
    assert_eq!(rig.installed(), new, "the release is the installed build");
    let started = rig.builds.started.borrow();
    assert_eq!(started.len(), 1, "one hand-over");
    assert_eq!(
        started[0].0,
        rig.bin.join(program_name()),
        "the installed build takes over"
    );
    assert_eq!(
        started[0].1,
        vec![
            "update".to_owned(),
            "--after".to_owned(),
            from.clone(),
            "--dir".to_owned(),
            rig.bin.display().to_string(),
        ],
        "with the old version"
    );
    let doctors = rig.builds.doctors.borrow();
    assert_eq!(doctors.len(), 2, "both builds ran doctor");
    assert!(
        doctors.iter().all(|(_, config, store)| *config && *store),
        "on a scratch home with the config and a copy of the store: {doctors:?}"
    );
    assert_eq!(
        doctors[0].0,
        rig.bin.join(program_name()),
        "the installed build first"
    );
    let release_dir = rig.home.root().join("updates/v0.1.6");
    assert!(release_dir.join(ASSET).is_file(), "the download stays");
    assert!(
        !release_dir.join("smoke").exists(),
        "the scratch home is removed"
    );
    assert_eq!(rig.events("update-started").len(), 1, "started is logged");
    assert!(rig.state().last_failure.is_none(), "no failure");
}

#[test]
fn a_hash_mismatch_latches_the_release_until_a_newer_one() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    let (release, files) = release_files(
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
        Some("something else"),
    );
    rig.releases.publish(release, files);
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::Failed { step, kind: FailureKind::Deterministic, .. } if step == "hash"),
        "{report:?}"
    );
    assert!(report.failed(), "exits non-zero");
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    assert_eq!(
        rig.events("update-failed").len(),
        1,
        "the failure is logged"
    );
    let (warn, detail) = doctor_summary(&rig.home, &rig.config, true);
    assert!(warn, "doctor warns: {detail}");
    assert!(detail.contains("hash"), "{detail}");
    let downloads = rig.releases.downloads().len();
    clock.advance(600);
    let again = rig.run(&clock, plain());
    assert!(
        matches!(&again, UpdateReport::Skipped { reason, .. } if reason == "failed-here"),
        "latched: {again:?}"
    );
    assert_eq!(
        rig.releases.downloads().len(),
        downloads,
        "not downloaded again"
    );
    assert_eq!(rig.events("update-skipped").len(), 1, "the skip is logged");
    publish(
        &rig.releases,
        "v0.1.7",
        "2026-11-22T13:00:00Z",
        &line("0.1.7", "ccc333"),
    );
    let newer = rig.run(&clock, plain());
    assert!(matches!(newer, UpdateReport::Installed { .. }), "{newer:?}");
    assert!(
        !doctor_summary(&rig.home, &rig.config, true).0,
        "the warning clears"
    );
}

#[test]
fn a_transient_failure_backs_off_before_asking_again() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    rig.releases.fail_next(ReleaseError::Transfer {
        what: "the newest release".to_owned(),
        detail: "timed out".to_owned(),
    });
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::Failed { kind: FailureKind::Transient, attempts: 1, step, .. } if step == "ask"),
        "{report:?}"
    );
    assert!(
        rig.events("update-failed").is_empty(),
        "a first transient failure is quiet"
    );
    assert!(
        !doctor_summary(&rig.home, &rig.config, true).0,
        "and no doctor warning"
    );
    let requests = rig.releases.requests();
    clock.advance(2);
    let waiting = rig.run(&clock, plain());
    assert!(
        matches!(waiting, UpdateReport::Waiting { .. }),
        "{waiting:?}"
    );
    assert_eq!(
        rig.releases.requests(),
        requests,
        "GitHub is not asked while backing off"
    );
    clock.advance(3);
    let retried = rig.run(&clock, plain());
    assert!(
        matches!(retried, UpdateReport::Installed { .. }),
        "{retried:?}"
    );
}

#[test]
fn transient_failures_are_reported_from_the_third() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    for attempt in 1..=3 {
        rig.releases.fail_next(ReleaseError::RateLimited {
            what: "the newest release".to_owned(),
            status: 403,
            signed_in: false,
        });
        let report = rig.run(&clock, plain());
        assert!(
            matches!(report, UpdateReport::Failed { attempts, .. } if attempts == attempt),
            "{report:?}"
        );
        clock.advance(61);
    }
    assert_eq!(
        rig.events("update-failed").len(),
        1,
        "only the third is logged"
    );
    assert!(
        doctor_summary(&rig.home, &rig.config, true).0,
        "doctor warns from the third"
    );
}

#[test]
fn a_held_lock_leaves_a_pending_mark() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    let held = UpdateLock::try_take(&rig.home).unwrap().unwrap();
    let report = rig.run(&clock, plain());
    assert_eq!(report, UpdateReport::Pending, "another update runs");
    assert!(
        rig.home.root().join(PENDING_FILE).is_file(),
        "it is asked to run again"
    );
    assert_eq!(rig.releases.requests(), 0, "GitHub is not asked");
    drop(held);
    let report = rig.run(&clock, plain());
    assert!(
        matches!(report, UpdateReport::Installed { .. }),
        "{report:?}"
    );
    assert!(
        !rig.home.root().join(PENDING_FILE).exists(),
        "the mark is taken up"
    );
}

#[test]
fn a_dev_build_gives_way_only_to_a_release_published_after_it() {
    let rig = Rig::new(&line("0.1.0", "dev"));
    let clock = FakeClock::new(&rig.releases);
    let installed_at = parse_utc("2026-11-22T10:00:00Z").unwrap();
    std::fs::File::options()
        .write(true)
        .open(rig.bin.join(program_name()))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_millis(installed_at))
        .unwrap();
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T09:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::Skipped { reason, .. } if reason == "dev-build"),
        "{report:?}"
    );
    assert_eq!(
        rig.installed(),
        line("0.1.0", "dev"),
        "the test install stays"
    );
    publish(
        &rig.releases,
        "v0.1.7",
        "2026-11-22T11:00:00Z",
        &line("0.1.7", "ccc333"),
    );
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::Installed { tag, .. } if tag == "v0.1.7"),
        "{report:?}"
    );
}

#[test]
fn to_refuses_a_release_that_knows_an_older_schema_or_does_not_exist() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    let old = format!("headwork 0.1.4 (abc000, schema {})", schema() - 1);
    publish(&rig.releases, "v0.1.4", "2026-11-20T11:00:00Z", &old);
    let to = |tag: &str| UpdateOptions {
        to: Version::from_tag(tag),
        ..UpdateOptions::default()
    };
    let report = rig.run(&clock, to("v0.1.4"));
    assert!(
        matches!(&report, UpdateReport::Refused { tag, reason } if tag == "v0.1.4" && reason.contains("older")),
        "{report:?}"
    );
    assert!(report.failed(), "exits non-zero");
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    let missing = rig.run(&clock, to("v0.1.99"));
    assert!(
        matches!(&missing, UpdateReport::Refused { reason, .. } if reason.contains("no release")),
        "{missing:?}"
    );
}

#[test]
fn to_installs_an_older_release_as_a_rollback() {
    let rig = Rig::with(&line("0.1.5", "aaa111"), false);
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.4",
        "2026-11-20T11:00:00Z",
        &line("0.1.4", "abc000"),
    );
    publish(
        &rig.releases,
        "v0.1.5",
        "2026-11-21T11:00:00Z",
        &line("0.1.5", "aaa111"),
    );
    let report = rig.run(
        &clock,
        UpdateOptions {
            to: Version::from_tag("v0.1.4"),
            ..UpdateOptions::default()
        },
    );
    assert!(
        matches!(&report, UpdateReport::Installed { tag, .. } if tag == "v0.1.4"),
        "even with updates off: {report:?}"
    );
    assert_eq!(rig.installed(), line("0.1.4", "abc000"), "rolled back");
}

#[test]
fn a_failing_smoke_test_installs_nothing() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &format!("{}\nsmoke-fail", line("0.1.6", "bbb222")),
    );
    let report = rig.run(&clock, plain());
    let UpdateReport::Failed { step, error, .. } = &report else {
        unreachable!("failed: {report:?}")
    };
    assert_eq!(step, "smoke", "step");
    assert!(
        error.starts_with("its doctor fails store on a copy"),
        "names only the check the installed build passes, not gh, which both fail: {error}"
    );
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
}

#[test]
fn a_dry_run_changes_nothing() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    let report = rig.run(
        &clock,
        UpdateOptions {
            dry_run: true,
            ..UpdateOptions::default()
        },
    );
    assert!(
        matches!(&report, UpdateReport::WouldInstall { tag, .. } if tag == "v0.1.6"),
        "{report:?}"
    );
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    for file in [STATE_FILE, "update.lock", "updates"] {
        assert!(
            !rig.home.root().join(file).exists(),
            "{file} is not written"
        );
    }
    assert!(rig.releases.downloads().is_empty(), "nothing downloaded");
    assert!(rig.events("update-started").is_empty(), "nothing logged");
}

#[test]
fn an_update_the_user_asks_for_runs_even_while_the_reminder_is_off() {
    let rig = Rig::with(&line("0.1.5", "aaa111"), false);
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    let report = rig.run(&clock, plain());
    assert!(
        !matches!(&report, UpdateReport::Skipped { reason, .. } if reason == "off"),
        "{report:?}"
    );
    assert_eq!(rig.releases.requests(), 1, "GitHub is asked");
}

#[test]
fn a_full_disk_skips() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    rig.disks.set(rig.home.root(), GIB);
    let clock = FakeClock::new(&rig.releases);
    let report = rig.run(&clock, plain());
    assert!(
        matches!(&report, UpdateReport::Skipped { reason, .. } if reason == "disk-stop"),
        "{report:?}"
    );
}

#[test]
fn wait_polls_once_a_minute_until_a_newer_release_appears() {
    let rig = Rig::new(&line("0.1.6", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "aaa111"),
    );
    *clock.on_sleep.borrow_mut() = Some(release_files(
        "v0.1.7",
        "2026-11-22T12:00:30Z",
        &line("0.1.7", "ccc333"),
        None,
    ));
    let report = rig.run(
        &clock,
        UpdateOptions {
            wait_min: Some(30),
            ..UpdateOptions::default()
        },
    );
    assert!(
        matches!(&report, UpdateReport::Installed { tag, .. } if tag == "v0.1.7"),
        "{report:?}"
    );
    assert_eq!(clock.sleeps.get(), 1, "one minute's wait");
    let rig = Rig::new(&line("0.1.6", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "aaa111"),
    );
    let report = rig.run(
        &clock,
        UpdateOptions {
            wait_min: Some(3),
            ..UpdateOptions::default()
        },
    );
    assert!(
        matches!(report, UpdateReport::UpToDate { .. }),
        "{report:?}"
    );
    assert_eq!(clock.sleeps.get(), 3, "gives up after its minutes");
}

#[test]
fn after_records_the_install_and_runs_again_when_asked_meanwhile() {
    let rig = Rig::new(&line("0.1.6", "bbb222"));
    let clock = FakeClock::new(&rig.releases);
    std::fs::write(rig.home.root().join(PENDING_FILE), "").unwrap();
    let text = format!("0.1.6 (bbb222, schema {})", schema());
    let report = after(
        &rig.env(&clock),
        "0.1.5 (aaa111, schema 14)",
        ThisBuild {
            text: &text,
            release: Version::from_tag("v0.1.6"),
            commit: Some("bbb222"),
        },
    )
    .unwrap();
    assert!(
        matches!(&report.checkout, Forward::NotForwarded { .. }),
        "the main folder is no git checkout: {report:?}"
    );
    assert_eq!(
        report.again.as_ref().map(|again| again.pid),
        Some(4242),
        "runs again"
    );
    assert!(
        !rig.home.root().join(PENDING_FILE).exists(),
        "the mark is taken up"
    );
    let installed = rig.events("update-installed");
    assert_eq!(installed.len(), 1, "installed is logged");
    assert_eq!(installed[0]["tag"], "v0.1.6", "tag");
    assert_eq!(installed[0]["from"], "0.1.5 (aaa111, schema 14)", "from");
    assert_eq!(
        rig.events("checkout-not-forwarded").len(),
        1,
        "the checkout is logged"
    );
    let started = rig.builds.started.borrow();
    assert_eq!(started[0].1[0], "update", "a plain update");
}

#[test]
fn after_raises_the_pending_note_of_the_installed_release() {
    let rig = Rig::new(&line("0.1.6", "bbb222"));
    let clock = FakeClock::new(&rig.releases);
    let origin = rig.main.parent().unwrap().join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--quiet", "-b", "master"]);
    commit_file(
        &origin,
        "migrations/n.toml",
        "id = \"n\"\ntitle = \"Note\"\ncheck = \"false\"\npull = false\n\n[[step]]\nkind = \"agent\"\nrun = \"true\"\n",
    );
    std::fs::remove_dir_all(&rig.main).unwrap();
    git(
        rig.main.parent().unwrap(),
        &["clone", "--quiet", origin.to_str().unwrap(), "main"],
    );
    let text = format!("0.1.6 (bbb222, schema {})", schema());
    after(
        &rig.env(&clock),
        "0.1.5 (aaa111, schema 14)",
        ThisBuild {
            text: &text,
            release: Version::from_tag("v0.1.6"),
            commit: Some("bbb222"),
        },
    )
    .unwrap();
    let store = Store::open(&rig.home.root().join("state.db")).unwrap();
    assert_eq!(
        store
            .open_finding_keys(headwork_core::FindingId::MigrationPending)
            .unwrap(),
        ["migration-pending:headwork/n"],
        "the pending note stands after the update"
    );
    assert!(
        !store.migrations_check_due().unwrap(),
        "the check is stamped, so the tick does not repeat it today"
    );
}

#[test]
fn after_starts_no_second_update_when_none_is_needed() {
    let rig = Rig::new(&line("0.1.6", "bbb222"));
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
    );
    let report = after(
        &rig.env(&clock),
        "0.1.5 (aaa111, schema 14)",
        ThisBuild {
            text: "0.1.6 (bbb222, schema 14)",
            release: Version::from_tag("v0.1.6"),
            commit: None,
        },
    )
    .unwrap();
    assert_eq!(report.again, None, "nothing newer, nothing asked");
    publish(
        &rig.releases,
        "v0.1.7",
        "2026-11-22T13:00:00Z",
        &line("0.1.7", "ccc333"),
    );
    let report = after(
        &rig.env(&clock),
        "0.1.5 (aaa111, schema 14)",
        ThisBuild {
            text: "0.1.6 (bbb222, schema 14)",
            release: Version::from_tag("v0.1.6"),
            commit: None,
        },
    )
    .unwrap();
    assert!(report.again.is_some(), "a newer release appeared meanwhile");
    assert!(rig.main.is_dir(), "the main folder is untouched");
}

fn commit_file(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "--quiet", "-m", name]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn the_main_checkout_is_fast_forwarded_to_the_release_unless_it_has_work() {
    let rig = Rig::new(&line("0.1.6", "bbb222"));
    let origin = rig.main.parent().unwrap().join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--quiet", "-b", "master"]);
    commit_file(&origin, "README.md", "one");
    std::fs::remove_dir_all(&rig.main).unwrap();
    git(
        rig.main.parent().unwrap(),
        &["clone", "--quiet", origin.to_str().unwrap(), "main"],
    );
    let released = commit_file(&origin, "plugin/hooks.json", "{}");
    let at = rig
        .main
        .parent()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let script = format!(
        "if mkdir '{at}/failed' 2>/dev/null; then\n\
         echo \"error: cannot lock ref 'r': is at a but expected b\" >&2; exit 1\nfi\n\
         exec git upload-pack \"$@\"\n"
    );
    std::fs::write(rig.main.parent().unwrap().join("upload-pack.sh"), script).unwrap();
    let upload = format!("sh '{at}/upload-pack.sh'");
    git(&rig.main, &["config", "remote.origin.uploadpack", &upload]);
    let forward = forward_checkout(&rig.home, &rig.config, Some(&released));
    let Forward::Forwarded {
        to, plugin_changed, ..
    } = &forward
    else {
        unreachable!("forwarded: {forward:?}")
    };
    assert_eq!(to, &released, "to the release");
    assert!(plugin_changed, "plugin files changed");
    assert_eq!(
        git(&rig.main, &["rev-parse", "HEAD"]),
        released,
        "HEAD moved"
    );
    assert_eq!(
        forward_checkout(&rig.home, &rig.config, Some(&released)),
        Forward::AlreadyThere,
        "a second run finds it there"
    );
    let next = commit_file(&origin, "src.txt", "two");
    std::fs::write(rig.main.join("README.md"), "local edit").unwrap();
    let dirty = forward_checkout(&rig.home, &rig.config, Some(&next));
    assert!(
        matches!(&dirty, Forward::NotForwarded { reason } if reason.contains("uncommitted")),
        "{dirty:?}"
    );
    git(&rig.main, &["checkout", "--quiet", "--", "README.md"]);
    git(&rig.main, &["checkout", "--quiet", "-b", "feature"]);
    let branch = forward_checkout(&rig.home, &rig.config, Some(&next));
    assert!(
        matches!(&branch, Forward::NotForwarded { reason } if reason.contains("feature")),
        "{branch:?}"
    );
    git(&rig.main, &["checkout", "--quiet", "master"]);
    commit_file(&rig.main, "local.txt", "mine");
    let ahead = forward_checkout(&rig.home, &rig.config, Some(&next));
    assert!(
        matches!(&ahead, Forward::NotForwarded { reason } if reason.contains("local commits")),
        "{ahead:?}"
    );
    assert!(
        matches!(
            forward_checkout(&rig.home, &rig.config, Some("--upload-pack=x")),
            Forward::NotForwarded { .. }
        ),
        "an option is never passed as a commit"
    );
}

#[test]
fn sums_files_are_read_as_sha256sum_writes_them() {
    let hash = "a".repeat(64);
    let upper = "B".repeat(64);
    let sums = format!("{hash}  one\n{upper} *two\nshort  three\n");
    assert_eq!(expected_hash(&sums, "one"), Some(hash), "text mode");
    assert_eq!(
        expected_hash(&sums, "two"),
        Some("b".repeat(64)),
        "binary mode, lower case"
    );
    assert_eq!(expected_hash(&sums, "three"), None, "not a hash");
    assert_eq!(expected_hash(&sums, "four"), None, "not listed");
}

#[test]
fn the_smoke_test_reads_the_report_doctor_prints() {
    use headwork::ops::doctor::{Check, DoctorReport, Status};
    use headwork::ops::update::doctor_checks;
    let report = DoctorReport {
        checks: vec![
            Check {
                id: "store",
                status: Status::Fail,
                detail: "schema 99".to_owned(),
                fix: None,
            },
            Check {
                id: "gh",
                status: Status::Ok,
                detail: "logged in".to_owned(),
                fix: None,
            },
        ],
    };
    let text = serde_json::to_string_pretty(&report).unwrap();
    assert_eq!(
        doctor_checks(&text).unwrap(),
        vec![
            ("store".to_owned(), "fail".to_owned()),
            ("gh".to_owned(), "ok".to_owned())
        ],
        "ids and statuses"
    );
    assert!(doctor_checks("headwork: no config").is_err(), "no report");
}

#[test]
fn a_deterministic_failure_is_told_once_and_stands_until_a_later_release_installs() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    let (release, files) = release_files(
        "v0.1.6",
        "2026-11-22T11:00:00Z",
        &line("0.1.6", "bbb222"),
        Some("something else"),
    );
    rig.releases.publish(release, files);
    let report = rig.run(&clock, plain());
    assert!(report.failed(), "{report:?}");
    let notified = rig.notified();
    assert_eq!(notified.len(), 1, "one host notification: {notified:?}");
    assert!(
        notified[0].contains("v0.1.6") && notified[0].contains("hash"),
        "{notified:?}"
    );
    assert_eq!(
        rig.findings("finding"),
        ["update-failed:v0.1.6"],
        "a standing finding"
    );
    clock.advance(600);
    let again = rig.run(&clock, plain());
    assert!(
        matches!(&again, UpdateReport::Skipped { reason, .. } if reason == "failed-here"),
        "{again:?}"
    );
    assert_eq!(rig.notified().len(), 1, "told once");
    assert_eq!(rig.findings("finding").len(), 1, "raised once");
    publish(
        &rig.releases,
        "v0.1.7",
        "2026-11-22T13:00:00Z",
        &line("0.1.7", "ccc333"),
    );
    let newer = rig.run(&clock, plain());
    assert!(matches!(newer, UpdateReport::Installed { .. }), "{newer:?}");
    assert!(
        rig.findings("finding-cleared").is_empty(),
        "the old build hands over before clearing anything"
    );
    let text = format!("0.1.7 (ccc333, schema {})", schema());
    after(
        &rig.env(&clock),
        &format!("0.1.5 (aaa111, schema {})", schema()),
        ThisBuild {
            text: &text,
            release: Version::from_tag("v0.1.7"),
            commit: None,
        },
    )
    .unwrap();
    assert_eq!(
        rig.findings("finding-cleared"),
        ["update-failed:v0.1.6"],
        "the new build clears the finding"
    );
}

#[test]
fn transient_failures_are_told_from_the_third_and_only_once() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    let clock = FakeClock::new(&rig.releases);
    for attempt in 1..=4 {
        rig.releases.fail_next(ReleaseError::RateLimited {
            what: "the newest release".to_owned(),
            status: 403,
            signed_in: false,
        });
        rig.run(&clock, plain());
        let told = usize::from(attempt >= 3);
        assert_eq!(rig.notified().len(), told, "attempt {attempt}");
        assert_eq!(rig.findings("finding").len(), told, "attempt {attempt}");
        clock.advance(61);
    }
    assert_eq!(
        rig.findings("finding"),
        ["update-failed:transient"],
        "one finding for transient failures"
    );
    publish(
        &rig.releases,
        "v0.1.5",
        "2026-11-22T11:00:00Z",
        &line("0.1.5", "aaa111"),
    );
    let report = rig.run(&clock, plain());
    assert!(
        matches!(report, UpdateReport::UpToDate { .. }),
        "{report:?}"
    );
    assert_eq!(
        rig.findings("finding-cleared"),
        ["update-failed:transient"],
        "GitHub answering again with nothing to install clears it"
    );
}

#[derive(Debug, Default)]
struct FakeStarter {
    fail: bool,
    started: RefCell<Vec<Vec<String>>>,
}

impl UpdateStarter for FakeStarter {
    fn start(&self, args: &[String]) -> Result<Started> {
        self.started.borrow_mut().push(args.to_vec());
        if self.fail {
            anyhow::bail!("no such program");
        }
        Ok(Started {
            pid: 77,
            note: Some("inside the caller's job".to_owned()),
        })
    }
}

#[test]
fn a_trigger_starts_a_detached_update_and_logs_it_even_when_the_start_fails() {
    let rig = Rig::new(&line("0.1.6", "bbb222"));
    let store = rig.home.open_store().unwrap();
    let starter = FakeStarter::default();
    let triggered = trigger(
        &store,
        &starter,
        Actor::Worker,
        None,
        TriggeredBy::Desk,
        ask_args(),
    )
    .unwrap();
    assert_eq!(
        starter.started.borrow()[0],
        ["update"],
        "a plain update, as by hand"
    );
    assert_eq!(triggered.started.as_ref().map(|s| s.pid), Some(77), "pid");
    let failing = FakeStarter {
        fail: true,
        ..FakeStarter::default()
    };
    let failed = trigger(
        &store,
        &failing,
        Actor::User,
        None,
        TriggeredBy::Console,
        vec!["update".to_owned()],
    )
    .unwrap();
    assert!(
        failed.started.is_none() && failed.error.as_deref() == Some("no such program"),
        "{failed:?}"
    );
    drop(store);
    let events = rig.events("update-triggered");
    assert_eq!(events.len(), 2, "both logged: {events:?}");
    assert_eq!(events[0]["by"], "desk", "by");
    assert_eq!(events[0]["pid"], 77, "pid");
    assert_eq!(events[0]["note"], "inside the caller's job", "note");
    assert_eq!(events[1]["by"], "console", "by");
    assert_eq!(events[1]["error"], "no such program", "error");
}

#[test]
fn doctor_says_the_tick_polls_only_when_a_tick_is_running() {
    let rig = Rig::new("0.1.5");
    let (_, scheduled) = doctor_summary(&rig.home, &rig.config, true);
    assert!(scheduled.contains("looked for every"), "{scheduled}");
    let (_, unscheduled) = doctor_summary(&rig.home, &rig.config, false);
    assert!(!unscheduled.contains("looked for every"), "{unscheduled}");
    assert!(
        unscheduled.contains("nothing looks for a newer release"),
        "{unscheduled}"
    );
}

#[test]
fn prune_keeps_the_newest_releases_by_number_across_tag_shapes() {
    let dir = common::tempdir();
    let tags = [
        "v0.1.191",
        "v2026.12.5",
        "v2026.12.10.1",
        "v2026.12.10.2",
        "v2027.01.01.1",
    ];
    for tag in tags {
        std::fs::create_dir(dir.path().join(tag)).unwrap();
    }
    std::fs::write(dir.path().join("update.json"), "{}").unwrap();
    std::fs::create_dir(dir.path().join("scratch")).unwrap();
    prune(dir.path(), Version::from_tag("v2027.01.01.1").unwrap());
    for (tag, kept) in [
        ("v0.1.191", false),
        ("v2026.12.5", false),
        ("v2026.12.10.1", true),
        ("v2026.12.10.2", true),
        ("v2027.01.01.1", true),
        ("scratch", true),
    ] {
        assert_eq!(dir.path().join(tag).exists(), kept, "{tag}");
    }
    assert!(dir.path().join("update.json").exists(), "other files stay");
}

const NOW: &str = "2026-11-22T12:00:00Z";

fn old_line(schema_offset: usize) -> String {
    format!(
        "headwork 0.1.4 (abc000, schema {})",
        schema() - schema_offset
    )
}

fn rolling_back(restore: RestoreStore) -> UpdateOptions {
    UpdateOptions {
        to: Version::from_tag("v0.1.4"),
        restore_store: Some(restore),
        ..UpdateOptions::default()
    }
}

fn live_path(rig: &Rig) -> PathBuf {
    rig.home.root().join("state.db")
}

fn minutes_ago(minutes: u128) -> u128 {
    u128::from(parse_utc(NOW).unwrap()) - minutes * 60_000
}

fn migration_copy(rig: &Rig, minutes: u128, schema_version: usize) -> PathBuf {
    let name = format!(
        "state-{schema_version}-to-{}-{}-1.db",
        schema_version + 1,
        minutes_ago(minutes)
    );
    copy_named(rig, "backups", &name, schema_version)
}

fn daily_copy(rig: &Rig, minutes: u128, schema_version: usize) -> PathBuf {
    let name = format!("daily-{}.db", minutes_ago(minutes));
    copy_named(rig, "backups", &name, schema_version)
}

/// Takes the record of every migration after the first `version` off the store at `path`, as if never applied.
fn rewind_to(path: &Path, version: usize) {
    let mut conn = rusqlite::Connection::open(path).unwrap();
    let tx = conn.transaction().unwrap();
    for migration in &MIGRATIONS[version..] {
        tx.execute(
            "DELETE FROM schema_migrations WHERE name = ?1",
            [migration.name],
        )
        .unwrap();
    }
    tx.pragma_update(None, "user_version", i64::try_from(version).unwrap())
        .unwrap();
    tx.commit().unwrap();
}

fn copy_named(rig: &Rig, folder: &str, name: &str, schema_version: usize) -> PathBuf {
    let dir = rig.home.root().join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let store = Store::open(&live_path(rig)).unwrap();
    store.copy_to(&path).unwrap();
    drop(store);
    rewind_to(&path, schema_version);
    path
}

fn park_live(rig: &Rig, parked: bool) {
    let mut store = Store::open(&live_path(rig)).unwrap();
    if parked {
        store
            .set_machine_mode(MachineMode::Parked, Actor::User)
            .unwrap();
    }
    store
        .append_event(Actor::User, None, None, "marker", &serde_json::json!({}))
        .unwrap();
}

fn events_in(path: &Path, kind: &str) -> Vec<serde_json::Value> {
    Store::open(path)
        .unwrap()
        .events(EventFilter {
            task: None,
            limit: u32::MAX,
        })
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == kind)
        .map(|event| event.data)
        .collect()
}

fn rollback_rig(old_schema_offset: usize) -> Rig {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    drop(Store::open(&live_path(&rig)).unwrap());
    publish(
        &rig.releases,
        "v0.1.4",
        "2026-11-20T11:00:00Z",
        &old_line(old_schema_offset),
    );
    publish(
        &rig.releases,
        "v0.1.5",
        "2026-11-21T11:00:00Z",
        &line("0.1.5", "aaa111"),
    );
    rig
}

fn assert_untouched(rig: &Rig) {
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    assert!(
        !events_in(&live_path(rig), "marker").is_empty(),
        "the live store is the one that was there"
    );
    assert!(rig.state().last_failure.is_none(), "no hold");
    assert!(rig.builds.started.borrow().is_empty(), "no hand-over");
}

#[test]
fn a_rollback_across_a_migration_is_refused_unless_the_machine_is_parked() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 30, schema() - 1);
    park_live(&rig, false);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("headwork park") && reason.contains("headwork resume")),
        "{report:?}"
    );
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    assert!(rig.state().last_failure.is_none(), "no hold");
}

#[test]
fn a_rollback_is_refused_when_no_copy_is_one_the_release_can_open() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 30, schema());
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("no copy of the store")),
        "{report:?}"
    );
    assert!(report.failed(), "exits non-zero");
    assert_untouched(&rig);
}

#[test]
fn a_rollback_puts_back_the_newest_copy_the_release_can_open_and_keeps_the_replaced_store() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 300, schema() - 1);
    let newest = migration_copy(&rig, 100, schema() - 1);
    migration_copy(&rig, 10, schema());
    daily_copy(&rig, 5, schema() - 1);
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    let UpdateReport::RolledBack(done) = &report else {
        unreachable!("rolled back: {report:?}")
    };
    assert_eq!(done.tag, "v0.1.4", "tag");
    assert!(
        done.copy
            .ends_with(newest.file_name().unwrap().to_str().unwrap()),
        "the newest migration copy at most the release's schema: {}",
        done.copy
    );
    assert_eq!(done.copy_age_s, Some(100 * 60), "the age of the copy");
    assert_eq!(
        done.copy_schema,
        i64::try_from(schema() - 1).unwrap(),
        "its schema"
    );
    assert_eq!(rig.installed(), old_line(1), "the old build is installed");
    assert_eq!(
        Store::schema_of(&live_path(&rig)).unwrap(),
        i64::try_from(schema() - 1).unwrap(),
        "the live store is the copy"
    );
    let kept = PathBuf::from(done.kept_store.clone().unwrap());
    assert!(
        kept.is_file(),
        "the replaced store is kept: {}",
        kept.display()
    );
    assert_eq!(
        events_in(&kept, "marker").len(),
        1,
        "with what was written after the copy"
    );
    let logged = events_in(&kept, "update-rolled-back");
    assert_eq!(
        logged.len(),
        1,
        "update-rolled-back is logged in the kept store"
    );
    assert_eq!(logged[0]["tag"], "v0.1.4", "event tag");
    assert_eq!(logged[0]["copy_age_s"], 100 * 60, "event copy age");
    assert_eq!(logged[0]["copy"], done.copy, "event copy");
    assert!(done.event_error.is_none(), "{:?}", done.event_error);
    let doctors = rig.builds.doctors.borrow();
    assert_eq!(doctors.len(), 1, "only the old build ran doctor");
    assert_eq!(
        doctors[0].0,
        rig.home.root().join("updates/v0.1.4").join(ASSET),
        "the downloaded old release"
    );
    assert!(
        doctors[0].1 && doctors[0].2,
        "on a scratch home with the config and the copy: {doctors:?}"
    );
    let started = rig.builds.started.borrow();
    assert_eq!(started.len(), 1, "one hand-over");
    assert_eq!(
        started[0].1[..2],
        ["update".to_owned(), "--after".to_owned()],
        "the old build finishes the update"
    );
    assert_eq!(started[0].1[2], done.from, "with the version it replaced");
    let state = rig.state();
    let held = state.last_failure.unwrap();
    assert_eq!(
        held.step, "rollback",
        "the release rolled away from is held back"
    );
    assert_eq!(held.kind, FailureKind::Deterministic, "deterministically");
    assert_eq!(held.tag, Version::from_tag("v0.1.5"), "by its tag");
}

#[test]
fn an_explicit_copy_wins_over_a_newer_one() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    let older = migration_copy(&rig, 300, schema() - 1);
    migration_copy(&rig, 10, schema() - 1);
    park_live(&rig, true);
    let name = older.file_name().unwrap().into();
    let report = rig.run(&clock, rolling_back(RestoreStore::Copy(name)));
    let UpdateReport::RolledBack(done) = &report else {
        unreachable!("rolled back: {report:?}")
    };
    assert!(
        done.copy
            .ends_with(older.file_name().unwrap().to_str().unwrap()),
        "{}",
        done.copy
    );
    assert_eq!(done.copy_age_s, Some(300 * 60), "its age");
}

#[test]
fn an_explicit_copy_the_release_cannot_open_is_refused() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    let newer = migration_copy(&rig, 10, schema());
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Copy(newer)));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("newer than")),
        "{report:?}"
    );
    assert_untouched(&rig);
}

#[test]
fn a_rollback_whose_smoke_test_fails_on_the_copy_changes_nothing() {
    let rig = Rig::new(&line("0.1.5", "aaa111"));
    drop(Store::open(&live_path(&rig)).unwrap());
    let clock = FakeClock::new(&rig.releases);
    publish(
        &rig.releases,
        "v0.1.4",
        "2026-11-20T11:00:00Z",
        &format!("{}\nsmoke-fail", old_line(1)),
    );
    migration_copy(&rig, 30, schema() - 1);
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("store check")),
        "{report:?}"
    );
    assert_untouched(&rig);
}

#[test]
fn a_rollback_dry_run_names_the_copy_and_changes_nothing() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 90, schema() - 1);
    let report = rig.run(
        &clock,
        UpdateOptions {
            dry_run: true,
            ..rolling_back(RestoreStore::Newest)
        },
    );
    let UpdateReport::WouldRollBack(plan) = &report else {
        unreachable!("would roll back: {report:?}")
    };
    assert_eq!(plan.copy_age_s, Some(90 * 60), "the age of the copy");
    assert_eq!(
        plan.copy_schema,
        i64::try_from(schema() - 1).unwrap(),
        "its schema"
    );
    assert!(!plan.parked, "the machine is not parked");
    assert!(report.to_string().contains("dry run"), "{report}");
    assert!(rig.builds.doctors.borrow().is_empty(), "no smoke test");
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
    assert_eq!(
        Store::schema_of(&live_path(&rig)).unwrap(),
        i64::try_from(schema()).unwrap(),
        "the store is as it was"
    );
    assert!(rig.state().last_failure.is_none(), "no hold");
    assert!(rig.builds.started.borrow().is_empty(), "no hand-over");
}

#[test]
fn a_failed_install_puts_the_replaced_store_back() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 30, schema() - 1);
    park_live(&rig, true);
    let blocker = rig
        .bin
        .join(format!("headwork.new{}", std::env::consts::EXE_SUFFIX));
    std::fs::create_dir_all(blocker.join("inner")).unwrap();
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("replaced store is back")),
        "{report:?}"
    );
    assert_untouched(&rig);
    assert_eq!(
        Store::schema_of(&live_path(&rig)).unwrap(),
        i64::try_from(schema()).unwrap(),
        "the live store is the replaced one again"
    );
}

#[test]
fn a_rollback_with_only_daily_copies_takes_the_newest_one_the_release_can_open() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    daily_copy(&rig, 500, schema() - 1);
    let wanted = daily_copy(&rig, 60, schema() - 1);
    daily_copy(&rig, 10, schema());
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    let UpdateReport::RolledBack(done) = &report else {
        unreachable!("rolled back: {report:?}")
    };
    assert!(
        done.copy
            .ends_with(wanted.file_name().unwrap().to_str().unwrap()),
        "{}",
        done.copy
    );
    assert_eq!(done.copy_age_s, Some(60 * 60), "its age");
}

#[test]
fn a_rollback_does_not_run_while_a_tick_holds_the_lock_and_leaves_it_free_after() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 30, schema() - 1);
    park_live(&rig, true);
    let held = match tick_lock::acquire(rig.home.root(), tick_lock::now_s()).unwrap() {
        Acquired::Held(held) => held,
        Acquired::Busy(_) => unreachable!("the lock is free at first"),
    };
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(
        matches!(&report, UpdateReport::Refused { reason, .. } if reason.contains("a tick is running")),
        "{report:?}"
    );
    assert_untouched(&rig);
    drop(held);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(matches!(&report, UpdateReport::RolledBack(_)), "{report:?}");
    assert!(
        matches!(
            tick_lock::acquire(rig.home.root(), tick_lock::now_s()).unwrap(),
            Acquired::Held(_)
        ),
        "the lock is free after the rollback"
    );
}

#[test]
fn a_rolled_back_release_is_held_until_a_newer_one_appears() {
    let rig = rollback_rig(0);
    let clock = FakeClock::new(&rig.releases);
    migration_copy(&rig, 30, schema());
    park_live(&rig, true);
    let report = rig.run(&clock, rolling_back(RestoreStore::Newest));
    assert!(matches!(&report, UpdateReport::RolledBack(_)), "{report:?}");
    assert_eq!(rig.installed(), old_line(0), "rolled back");
    let held = UpdateState::load(&rig.home).last_failure.unwrap();
    assert_eq!(
        held.tag,
        Version::from_tag("v0.1.5"),
        "the release rolled away from"
    );
    let skipped = rig.run(&clock, plain());
    assert!(
        matches!(&skipped, UpdateReport::Skipped { .. }),
        "the held release is not installed again: {skipped:?}"
    );
    assert_eq!(rig.installed(), old_line(0), "still the old build");
    publish(
        &rig.releases,
        "v0.1.6",
        "2026-11-22T11:30:00Z",
        &line("0.1.6", "ccc333"),
    );
    let newer = rig.run(&clock, plain());
    assert!(
        matches!(&newer, UpdateReport::Installed { tag, .. } if tag == "v0.1.6"),
        "{newer:?}"
    );
}

#[test]
fn to_an_older_schema_without_the_flag_is_refused_with_the_copy_it_would_use() {
    let rig = rollback_rig(1);
    let clock = FakeClock::new(&rig.releases);
    let copy = migration_copy(&rig, 30, schema() - 1);
    let report = rig.run(
        &clock,
        UpdateOptions {
            to: Version::from_tag("v0.1.4"),
            ..UpdateOptions::default()
        },
    );
    let UpdateReport::Refused { reason, .. } = &report else {
        unreachable!("refused: {report:?}")
    };
    assert!(reason.contains("--restore-store"), "{reason}");
    assert!(
        reason.contains(copy.file_name().unwrap().to_str().unwrap()),
        "{reason}"
    );
    assert_eq!(
        rig.installed(),
        line("0.1.5", "aaa111"),
        "nothing installed"
    );
}

#[test]
fn the_desk_and_console_rules_no_longer_list_update_as_the_users_alone() {
    for (name, text) in [
        ("desk", include_str!("../../../rules/desk.md")),
        ("console", include_str!("../../../rules/console.md")),
    ] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            !flat.contains("`restart`, `update`,"),
            "{name} still lists a plain update as the user's"
        );
        assert!(
            flat.contains("Call `update` (the tool) when the user asks"),
            "{name} lets the session run update on ask"
        );
        assert!(
            flat.contains("Call `release` (the tool) when the user asks")
                && flat.contains("other projects' releases"),
            "{name} releases headwork on ask, and nothing else"
        );
    }
}
