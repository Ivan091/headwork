//! The windowless tick on Windows: a launcher that runs `headwork tick` with no console window.
//!
//! Task Scheduler opens a console window for a console program on every run. The launcher, `headworkw.exe`, is a copy
//! of `headwork.exe` whose PE header names the GUI subsystem ([`gui_subsystem`]), so Windows gives it no console.
//! When a program named `headworkw` starts, it does nothing but [`forward`]: it runs the `headwork` beside it with the
//! same arguments under `CREATE_NO_WINDOW`, which gives that process a console of its own that is never shown. Every
//! console program the tick starts (git, gh, bash, zellij) shares that hidden console, so none opens a window either.
//! Output goes to `<home>/tick.log`, as on macOS.
//!
//! A launcher started as `headworkw tick --loop` stays and supervises the loop ([`supervise`]).
//!
//! `tick --install` writes the launcher ([`write_launcher`]) beside the program the task runs. It forwards to whatever
//! `headwork` sits beside it, so hot reload and `headwork update` need no new launcher. Why not `conhost --headless`:
//! `docs/history/decisions.md`, 2026-11-20 and 2026-11-22.

use headwork_adapters::spawn::Logged;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use headwork_adapters::proc;
use headwork_core::Actor;
use headwork_core::tick_loop::RESTART_EXIT;

use crate::home::Home;

/// The launcher's file stem.
pub const LAUNCHER_STEM: &str = "headworkw";

/// The log the launcher appends the tick's output to, in the home.
pub const LOG_NAME: &str = "tick.log";

/// The log is started afresh once it grows past this many bytes.
pub const LOG_LIMIT: u64 = 1024 * 1024;

const SUBSYSTEM_GUI: u16 = 2;
const SUBSYSTEM_CONSOLE: u16 = 3;
const PE_POINTER_AT: usize = 0x3c;
const OPTIONAL_HEADER_AFTER_PE: usize = 24;
const SUBSYSTEM_IN_OPTIONAL_HEADER: usize = 68;
const PE32_MAGIC: u16 = 0x10b;
const PE32_PLUS_MAGIC: u16 = 0x20b;

/// The launcher's file name in its folder.
#[must_use]
pub fn launcher_name() -> String {
    format!("{LAUNCHER_STEM}{}", std::env::consts::EXE_SUFFIX)
}

/// Whether the program at `exe` is the launcher.
#[must_use]
pub fn is_launcher(exe: &Path) -> bool {
    exe.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case(LAUNCHER_STEM))
}

fn u16_at(image: &[u8], at: usize) -> Option<u16> {
    let bytes = image.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes([*bytes.first()?, *bytes.get(1)?]))
}

fn u32_at(image: &[u8], at: usize) -> Option<u32> {
    let bytes: [u8; 4] = image.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// Where the subsystem field of the PE image `image` is, after checking its headers.
fn subsystem_offset(image: &[u8]) -> Result<usize> {
    if image.get(..2) != Some(b"MZ".as_slice()) {
        bail!("not a Windows program: no MZ header");
    }
    let pe = u32_at(image, PE_POINTER_AT)
        .and_then(|pe| usize::try_from(pe).ok())
        .context("not a Windows program: no PE header pointer")?;
    if image.get(pe..pe.saturating_add(4)) != Some(b"PE\0\0".as_slice()) {
        bail!("not a Windows program: no PE signature");
    }
    let optional = pe
        .checked_add(OPTIONAL_HEADER_AFTER_PE)
        .context("PE header out of range")?;
    match u16_at(image, optional) {
        Some(PE32_MAGIC | PE32_PLUS_MAGIC) => {}
        _ => bail!("not a Windows program: unknown optional header"),
    }
    optional
        .checked_add(SUBSYSTEM_IN_OPTIONAL_HEADER)
        .filter(|&at| u16_at(image, at).is_some())
        .context("PE optional header is cut short")
}

/// Marks the PE image `image` as a GUI program, so Windows starts it without a console.
///
/// # Errors
///
/// Fails when `image` is not a Windows program, or names a subsystem other than console or GUI.
pub fn gui_subsystem(image: &mut [u8]) -> Result<()> {
    let at = subsystem_offset(image)?;
    match u16_at(image, at) {
        Some(SUBSYSTEM_CONSOLE | SUBSYSTEM_GUI) => {}
        other => bail!("unexpected PE subsystem {other:?}"),
    }
    let field = image
        .get_mut(at..at.saturating_add(2))
        .context("PE optional header is cut short")?;
    field.copy_from_slice(&SUBSYSTEM_GUI.to_le_bytes());
    Ok(())
}

/// The subsystem the PE image `image` names: 2 GUI, 3 console.
///
/// # Errors
///
/// Fails when `image` is not a Windows program.
pub fn subsystem(image: &[u8]) -> Result<u16> {
    let at = subsystem_offset(image)?;
    u16_at(image, at).context("PE optional header is cut short")
}

/// Writes the launcher beside `program`, from a copy of `program`, replacing an older one; returns its path.
///
/// A launcher that runs at that moment is moved aside as an old copy, deleted by this or a later install
/// ([`super::install::clean`]).
///
/// # Errors
///
/// Fails when `program` cannot be read or is not a Windows program, or when the launcher cannot be written.
pub fn write_launcher(program: &Path) -> Result<PathBuf> {
    let dir = program
        .parent()
        .with_context(|| format!("{} has no folder", program.display()))?;
    let mut image =
        std::fs::read(program).with_context(|| format!("reading {}", program.display()))?;
    gui_subsystem(&mut image)
        .with_context(|| format!("making a launcher of {}", program.display()))?;
    let target = dir.join(launcher_name());
    let staged = dir.join(format!(
        "{LAUNCHER_STEM}.new{}",
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::write(&staged, &image).with_context(|| format!("writing {}", staged.display()))?;
    if target.exists() && std::fs::remove_file(&target).is_err() {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let aside = dir.join(format!(
            "headwork.old-w-{millis}{}",
            std::env::consts::EXE_SUFFIX
        ));
        std::fs::rename(&target, &aside)
            .with_context(|| format!("moving the running {} aside", target.display()))?;
    }
    std::fs::rename(&staged, &target)
        .with_context(|| format!("renaming {} to {}", staged.display(), target.display()))?;
    super::install::clean(dir)?;
    Ok(target)
}

/// The `headwork` beside the launcher at `launcher`.
#[must_use]
pub fn target_of(launcher: &Path) -> PathBuf {
    launcher.with_file_name(super::install::program_name())
}

/// Opens the log in `home_root` for appending, started afresh once it is over [`LOG_LIMIT`].
///
/// # Errors
///
/// Fails when the log cannot be opened.
pub fn open_log(home_root: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(home_root)
        .with_context(|| format!("creating {}", home_root.display()))?;
    let path = home_root.join(LOG_NAME);
    let full = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > LOG_LIMIT);
    std::fs::OpenOptions::new()
        .create(true)
        .append(!full)
        .write(true)
        .truncate(full)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))
}

/// The seconds the first wait before starting a crashed loop again lasts; each further crash doubles it.
pub const BACKOFF_START_S: u64 = 5;

/// The longest wait before starting a crashed loop again.
pub const BACKOFF_MAX_S: u64 = 300;

/// A run shorter than this many seconds that ends with the restart code is waited for like a crash.
pub const MIN_RUN_S: u64 = 30;

/// A run that lasted this many seconds counts as healthy: the next crash waits [`BACKOFF_START_S`] again.
pub const HEALTHY_RUN_S: u64 = 600;

const WATCH_SLICE: Duration = Duration::from_secs(2);
const HUNG_LOOK_EVERY: Duration = Duration::from_secs(30);

/// Whether `args` start the long-lived loop: `tick --loop`.
#[must_use]
pub fn is_loop(args: &[OsString]) -> bool {
    let words: Vec<&str> = args.iter().filter_map(|arg| arg.to_str()).collect();
    words.iter().find(|word| !word.starts_with('-')) == Some(&"tick") && words.contains(&"--loop")
}

/// How one run of the forwarded program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It exited with this code (none when a signal ended it).
    Exited(Option<i32>),
    /// Its run stamp was hung past the threshold, so it was ended.
    Hung,
}

/// What [`supervise`] acts through: starting the program, the life lock, sleeping and the event log.
pub trait Supervised {
    /// Starts the program and waits for it; returns how it ended and how many seconds it ran.
    ///
    /// # Errors
    ///
    /// Fails when the program cannot start.
    fn run(&mut self) -> Result<(Ended, u64)>;

    /// Whether no loop holds the life lock.
    fn life_lock_free(&mut self) -> bool;

    /// Waits `seconds`.
    fn sleep(&mut self, seconds: u64);

    /// Records an event about the supervised program.
    fn record(&mut self, reason: &str, data: &serde_json::Value);
}

fn exit_code(code: Option<i32>) -> ExitCode {
    code.and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

/// Keeps the loop running.
///
/// Starts it again at once after the restart code (when it ran at least [`MIN_RUN_S`] seconds, else with the same growing
/// wait, so a restart code that comes back at once is no hot loop) or a hung run, and after any other failure
/// with a growing wait ([`BACKOFF_START_S`] doubling to [`BACKOFF_MAX_S`]) while the life lock is free. A clean exit
/// (code 0) ends the supervision, and so does a failure with the life lock held by another loop.
pub fn supervise(host: &mut impl Supervised) -> ExitCode {
    let mut wait = BACKOFF_START_S;
    loop {
        let (ended, ran_s, error) = match host.run() {
            Ok((ended, ran_s)) => (ended, ran_s, None),
            Err(error) => (Ended::Exited(None), 0, Some(format!("{error:#}"))),
        };
        let code = match ended {
            Ended::Hung => {
                host.record("tick-hung", &serde_json::json!({ "ran_s": ran_s }));
                wait = BACKOFF_START_S;
                continue;
            }
            Ended::Exited(code) => code,
        };
        if code == Some(i32::from(RESTART_EXIT)) {
            if ran_s >= MIN_RUN_S {
                wait = BACKOFF_START_S;
                continue;
            }
            host.record(
                "restart-code-again",
                &serde_json::json!({ "ran_s": ran_s, "wait_s": wait }),
            );
            host.sleep(wait);
            wait = (wait * 2).min(BACKOFF_MAX_S);
            continue;
        }
        if code == Some(0) {
            return ExitCode::SUCCESS;
        }
        if ran_s >= HEALTHY_RUN_S {
            wait = BACKOFF_START_S;
        }
        if !host.life_lock_free() {
            return exit_code(code);
        }
        host.record(
            "crashed",
            &serde_json::json!({ "code": code, "ran_s": ran_s, "wait_s": wait, "error": error }),
        );
        host.sleep(wait);
        wait = (wait * 2).min(BACKOFF_MAX_S);
    }
}

/// Whether the hung run stamp is the child's own: a hung tick of another process is none of the launcher's business.
#[must_use]
pub fn is_childs_hang(stamp: Option<headwork_core::watch::TickStamp>, child: u32) -> bool {
    stamp.is_some_and(|stamp| stamp.pid == child)
}

fn spawn(program: &Path, args: &[OsString], home_root: &Path) -> Result<std::process::Child> {
    let log = open_log(home_root)?;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().context("sharing the log")?)
        .stderr(log);
    hide(&mut command);
    command
        .spawn_logged()
        .with_context(|| format!("running {}", program.display()))
}

struct Forwarded<'a> {
    program: PathBuf,
    args: &'a [OsString],
    home: &'a Home,
}

impl Supervised for Forwarded<'_> {
    fn run(&mut self) -> Result<(Ended, u64)> {
        let started = Instant::now();
        let mut child = spawn(&self.program, self.args, self.home.root())?;
        let mut last_look = Instant::now();
        loop {
            if let Some(status) = child.try_wait().context("waiting for the tick loop")? {
                return Ok((Ended::Exited(status.code()), started.elapsed().as_secs()));
            }
            std::thread::sleep(WATCH_SLICE);
            if last_look.elapsed() < HUNG_LOOK_EVERY {
                continue;
            }
            last_look = Instant::now();
            let stamp = super::tick_lock::hung(self.home.root(), super::tick_lock::now_s())
                .ok()
                .flatten();
            if is_childs_hang(stamp, child.id()) {
                drop(proc::kill_tree(child.id()));
                drop(child.kill());
                drop(child.wait());
                return Ok((Ended::Hung, started.elapsed().as_secs()));
            }
        }
    }

    fn life_lock_free(&mut self) -> bool {
        super::tick_loop::acquire(self.home.root()).is_ok_and(|lock| lock.is_some())
    }

    fn sleep(&mut self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }

    fn record(&mut self, reason: &str, data: &serde_json::Value) {
        if let Ok(store) = self.home.open_store() {
            let mut data = data.clone();
            data["reason"] = serde_json::json!(reason);
            drop(store.append_event(Actor::Tick, None, None, "tick-loop-restart", &data));
        }
    }
}

/// Runs the `headwork` beside `launcher` with `args` and no visible window, its output appended to the log in the
/// home; returns its exit code.
///
/// A plain run is forwarded once. `tick --loop` is supervised ([`supervise`]): started again after its restart code,
/// after a crash with a backoff, and after a hung run was ended.
///
/// # Errors
///
/// Fails when the log cannot be opened or the program cannot start.
pub fn forward(launcher: &Path, args: &[OsString], home: &Home) -> Result<ExitCode> {
    let program = target_of(launcher);
    if is_loop(args) {
        let mut host = Forwarded {
            program,
            args,
            home,
        };
        return Ok(supervise(&mut host));
    }
    let status = spawn(&program, args, home.root())?
        .wait()
        .with_context(|| format!("running {}", program.display()))?;
    Ok(exit_code(status.code()))
}

#[cfg(windows)]
fn hide(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
const fn hide(_command: &mut std::process::Command) {}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;

    fn image(magic: u16, subsystem: u16) -> Vec<u8> {
        let pe = 0x80_usize;
        let mut image = vec![0_u8; 0x200];
        image[..2].copy_from_slice(b"MZ");
        image[PE_POINTER_AT..PE_POINTER_AT + 4].copy_from_slice(&0x80_u32.to_le_bytes());
        image[pe..pe + 4].copy_from_slice(b"PE\0\0");
        let optional = pe + OPTIONAL_HEADER_AFTER_PE;
        image[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
        let at = optional + SUBSYSTEM_IN_OPTIONAL_HEADER;
        image[at..at + 2].copy_from_slice(&subsystem.to_le_bytes());
        image
    }

    #[test]
    fn a_console_program_becomes_a_gui_one() {
        for magic in [PE32_MAGIC, PE32_PLUS_MAGIC] {
            let mut bytes = image(magic, SUBSYSTEM_CONSOLE);
            let before = bytes.clone();
            assert_eq!(subsystem(&bytes).unwrap(), SUBSYSTEM_CONSOLE, "before");
            gui_subsystem(&mut bytes).unwrap();
            assert_eq!(subsystem(&bytes).unwrap(), SUBSYSTEM_GUI, "after");
            let changed = before.iter().zip(&bytes).filter(|(a, b)| a != b).count();
            assert_eq!(changed, 1, "only the subsystem byte changes");
        }
    }

    #[test]
    fn what_is_not_a_console_or_gui_program_is_refused() {
        assert!(
            gui_subsystem(&mut b"#!/bin/sh\n".to_vec()).is_err(),
            "script"
        );
        assert!(gui_subsystem(&mut b"MZ".to_vec()).is_err(), "cut short");
        assert!(
            gui_subsystem(&mut image(0x999, SUBSYSTEM_CONSOLE)).is_err(),
            "magic"
        );
        assert!(
            gui_subsystem(&mut image(PE32_PLUS_MAGIC, 10)).is_err(),
            "EFI"
        );
        let mut bad_pointer = image(PE32_PLUS_MAGIC, SUBSYSTEM_CONSOLE);
        bad_pointer[PE_POINTER_AT..PE_POINTER_AT + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            gui_subsystem(&mut bad_pointer).is_err(),
            "pointer past the end"
        );
    }

    struct Script {
        runs: std::collections::VecDeque<(Ended, u64)>,
        lock_free: bool,
        slept: Vec<u64>,
        recorded: Vec<String>,
        data: Vec<serde_json::Value>,
        started: u32,
    }

    impl Script {
        fn new(runs: &[(Ended, u64)]) -> Self {
            Self {
                runs: runs.iter().copied().collect(),
                lock_free: true,
                slept: Vec::new(),
                recorded: Vec::new(),
                data: Vec::new(),
                started: 0,
            }
        }
    }

    impl Supervised for Script {
        fn run(&mut self) -> Result<(Ended, u64)> {
            self.started += 1;
            self.runs
                .pop_front()
                .map_or_else(|| bail!("no more runs"), Ok)
        }

        fn life_lock_free(&mut self) -> bool {
            self.lock_free
        }

        fn sleep(&mut self, seconds: u64) {
            self.slept.push(seconds);
        }

        fn record(&mut self, reason: &str, data: &serde_json::Value) {
            self.recorded.push(reason.to_owned());
            self.data.push(data.clone());
        }
    }

    const RESTART: Ended = Ended::Exited(Some(75));
    const CRASH: Ended = Ended::Exited(Some(1));
    const CLEAN: Ended = Ended::Exited(Some(0));

    #[test]
    fn only_tick_loop_is_supervised() {
        let args = |words: &[&str]| -> Vec<OsString> { words.iter().map(OsString::from).collect() };
        assert!(is_loop(&args(&["tick", "--loop"])), "loop");
        assert!(!is_loop(&args(&["tick"])), "plain tick");
        assert!(!is_loop(&args(&["dash", "--loop"])), "another command");
        assert!(!is_loop(&args(&[])), "nothing");
    }

    #[test]
    fn the_restart_code_starts_the_loop_again_at_once() {
        let mut host = Script::new(&[(RESTART, 100), (RESTART, 100), (CLEAN, 3)]);
        assert_eq!(
            supervise(&mut host),
            ExitCode::SUCCESS,
            "ends on a clean exit"
        );
        assert_eq!(host.started, 3, "started three times");
        assert!(host.slept.is_empty(), "no wait after a restart code");
    }

    #[test]
    fn a_restart_code_that_comes_back_at_once_is_no_hot_loop() {
        let mut host = Script::new(&[
            (RESTART, 1),
            (RESTART, 2),
            (RESTART, 3),
            (RESTART, MIN_RUN_S),
            (CLEAN, 1),
        ]);
        supervise(&mut host);
        assert_eq!(
            host.slept,
            [5, 10, 20],
            "short restarts wait, a run of MIN_RUN_S does not"
        );
    }

    #[test]
    fn the_error_of_a_program_that_cannot_start_is_recorded() {
        let mut host = Script::new(&[]);
        supervise_after_failures(&mut host, 1);
        assert_eq!(host.recorded, ["crashed"], "recorded");
        assert_eq!(host.data[0]["error"], "no more runs", "with the reason");
    }

    #[test]
    fn only_the_childs_own_hung_stamp_ends_it() {
        use headwork_core::watch::TickStamp;
        let stamp = Some(TickStamp {
            pid: 7,
            started_s: 1,
        });
        assert!(is_childs_hang(stamp, 7), "its own");
        assert!(!is_childs_hang(stamp, 8), "another process");
        assert!(!is_childs_hang(None, 7), "no hung stamp");
    }

    #[test]
    fn a_crash_waits_five_seconds_doubling_to_five_minutes() {
        let mut runs = vec![(CRASH, 1); 9];
        runs.push((CLEAN, 1));
        let mut host = Script::new(&runs);
        supervise(&mut host);
        assert_eq!(
            host.slept,
            [5, 10, 20, 40, 80, 160, 300, 300, 300],
            "backoff"
        );
        assert_eq!(host.recorded.len(), 9, "each crash recorded");
    }

    #[test]
    fn a_healthy_run_resets_the_backoff() {
        let mut host = Script::new(&[(CRASH, 1), (CRASH, 1), (CRASH, HEALTHY_RUN_S), (CLEAN, 1)]);
        supervise(&mut host);
        assert_eq!(host.slept, [5, 10, 5], "reset after a long run");
    }

    #[test]
    fn a_crash_with_the_life_lock_held_elsewhere_ends_the_supervision() {
        let mut host = Script::new(&[(Ended::Exited(Some(3)), 1)]);
        host.lock_free = false;
        assert_eq!(supervise(&mut host), ExitCode::from(3), "its own code");
        assert_eq!(host.started, 1, "not started again");
    }

    #[test]
    fn a_hung_run_is_recorded_and_started_again_at_once() {
        let mut host = Script::new(&[(Ended::Hung, 1000), (CLEAN, 1)]);
        supervise(&mut host);
        assert_eq!(
            host.recorded,
            ["tick-hung"],
            "recorded as a tick-hung restart"
        );
        assert_eq!(host.started, 2, "started again");
        assert!(host.slept.is_empty(), "no wait");
    }

    #[test]
    fn a_program_that_cannot_start_is_tried_again_with_a_wait() {
        let mut host = Script::new(&[]);
        supervise_after_failures(&mut host, 2);
        assert_eq!(host.slept, [5, 10], "waits while it fails to start");
    }

    fn supervise_after_failures(host: &mut Script, failures: u32) {
        struct Limited<'a> {
            inner: &'a mut Script,
            left: u32,
        }

        impl Supervised for Limited<'_> {
            fn run(&mut self) -> Result<(Ended, u64)> {
                if self.left == 0 {
                    return Ok((CLEAN, 0));
                }
                self.left -= 1;
                self.inner.run()
            }

            fn life_lock_free(&mut self) -> bool {
                self.inner.life_lock_free()
            }

            fn sleep(&mut self, seconds: u64) {
                self.inner.sleep(seconds);
            }

            fn record(&mut self, reason: &str, data: &serde_json::Value) {
                self.inner.record(reason, data);
            }
        }

        supervise(&mut Limited {
            inner: host,
            left: failures,
        });
    }

    #[test]
    fn the_launcher_is_told_by_its_name() {
        assert!(is_launcher(Path::new("C:/bin/headworkw.exe")), "exe");
        assert!(is_launcher(Path::new("C:/bin/HeadworkW.EXE")), "case");
        assert!(!is_launcher(Path::new("C:/bin/headwork.exe")), "headwork");
        assert_eq!(
            target_of(Path::new("C:/bin/headworkw.exe")),
            Path::new("C:/bin").join(super::super::install::program_name()),
            "the headwork beside it"
        );
    }

    #[test]
    fn the_launcher_is_written_beside_the_program_and_replaced() {
        let dir = crate::test_tmp::tempdir();
        let program = dir.path().join("headwork.exe");
        std::fs::write(&program, image(PE32_PLUS_MAGIC, SUBSYSTEM_CONSOLE)).unwrap();
        let launcher = write_launcher(&program).unwrap();
        assert_eq!(launcher, dir.path().join(launcher_name()), "beside");
        assert_eq!(
            subsystem(&std::fs::read(&launcher).unwrap()).unwrap(),
            SUBSYSTEM_GUI,
            "gui"
        );
        assert_eq!(
            subsystem(&std::fs::read(&program).unwrap()).unwrap(),
            SUBSYSTEM_CONSOLE,
            "the program itself stays a console program"
        );
        write_launcher(&program).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["headwork.exe", launcher_name().as_str()],
            "no leftovers"
        );
    }

    #[test]
    fn the_log_starts_afresh_when_full() {
        let dir = crate::test_tmp::tempdir();
        let path = dir.path().join(LOG_NAME);
        std::fs::write(&path, b"old\n").unwrap();
        drop(open_log(dir.path()).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"old\n", "appended to");
        std::fs::write(&path, vec![b'x'; usize::try_from(LOG_LIMIT).unwrap() + 1]).unwrap();
        drop(open_log(dir.path()).unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0, "started afresh");
    }

    #[cfg(windows)]
    #[test]
    fn a_real_build_can_be_made_a_launcher() {
        let mut bytes = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(
            subsystem(&bytes).unwrap(),
            SUBSYSTEM_CONSOLE,
            "a test binary is a console program"
        );
        gui_subsystem(&mut bytes).unwrap();
        assert_eq!(subsystem(&bytes).unwrap(), SUBSYSTEM_GUI, "patched");
    }
}
