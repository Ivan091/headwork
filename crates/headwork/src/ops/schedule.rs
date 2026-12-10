//! `tick --install` and `tick --uninstall` on Windows: the one scheduled task that runs `headwork tick`.
//!
//! macOS has a launch agent instead ([`super::launchd`]); elsewhere they refuse
//! ([`headwork_core::Platform::no_scheduler`]).
//!
//! The task is fixed: named [`TASK_NAME`], created from a task definition ([`task_xml`]) for the current user only while
//! they are logged on, so creating it needs no admin rights. It runs `headworkw tick --loop` at logon, and a time
//! trigger every [`EVERY_MINUTES`] minutes starts it again when it is gone (`IgnoreNew` while it runs, no time limit,
//! no stop on battery). The launcher keeps the loop running through a crash or a new build ([`super::windowless`]).
//! The `headwork` beside it is the installed one (`~/.local/bin`), which hot reload replaces in place, so a new build
//! needs no new task. Sessions run these only after the user's `Allow` tap.

use headwork_adapters::spawn::Logged;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Serialize;

/// The scheduled task's name.
pub const TASK_NAME: &str = "headwork tick";

/// How often the task runs, in minutes.
pub const EVERY_MINUTES: u32 = 5;

/// What `tick --install` or `--uninstall` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// The task was created.
    Created,
    /// The task existed and was replaced.
    Replaced,
    /// The task was removed.
    Removed,
    /// There was no task to remove.
    Absent,
}

/// What a scheduler change reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduleReport {
    /// The task's name.
    pub task: &'static str,
    /// What happened.
    pub change: Change,
    /// The command the task runs, when installed.
    pub command: Option<String>,
}

/// Runs `schtasks`, or a fake of it in tests.
pub trait Scheduler {
    /// Runs `schtasks` with `args`; returns whether it succeeded and what it printed.
    ///
    /// # Errors
    ///
    /// Fails when `schtasks` cannot start.
    fn schtasks(&self, args: &[String]) -> Result<(bool, String)>;
}

/// The system's `schtasks`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Schtasks;

impl Scheduler for Schtasks {
    fn schtasks(&self, args: &[String]) -> Result<(bool, String)> {
        let output = Command::new("schtasks")
            .args(args)
            .output_logged()
            .context("running `schtasks`")?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok((output.status.success(), text.trim().to_owned()))
    }
}

/// The program the task runs: the installed `headwork` when there is one, else this program.
#[must_use]
pub fn program(installed: &Path, current: &Path) -> PathBuf {
    if installed.is_file() {
        installed.to_path_buf()
    } else {
        current.to_path_buf()
    }
}

/// The arguments the task runs the program with.
pub const ARGUMENTS: &str = "tick --loop";

/// The program with Windows separators.
#[must_use]
pub fn windows_path(exe: &Path) -> String {
    exe.display().to_string().replace('/', "\\")
}

/// The command line the task runs: the program, quoted, with Windows separators, then `tick --loop`.
#[must_use]
pub fn task_command(exe: &Path) -> String {
    format!("\"{}\" {ARGUMENTS}", windows_path(exe))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The task's definition for the current `user` (`DOMAIN\name`), which runs `exe` with [`ARGUMENTS`].
///
/// A logon trigger starts the loop; a time trigger every [`EVERY_MINUTES`] minutes with no end starts it again when it
/// is gone, and `IgnoreNew` makes that a no-op while it runs. No time limit, no stop on battery, no admin rights.
#[must_use]
pub fn task_xml(exe: &Path, user: &str) -> String {
    let user = escape(user);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
         \x20 <RegistrationInfo>\r\n    <Description>headwork tick loop</Description>\r\n  </RegistrationInfo>\r\n\
         \x20 <Triggers>\r\n\
         \x20   <LogonTrigger>\r\n      <Enabled>true</Enabled>\r\n      <UserId>{user}</UserId>\r\n    </LogonTrigger>\r\n\
         \x20   <TimeTrigger>\r\n      <Repetition>\r\n        <Interval>PT{EVERY_MINUTES}M</Interval>\r\n      </Repetition>\r\n\
         \x20     <StartBoundary>2026-01-01T00:00:00</StartBoundary>\r\n      <Enabled>true</Enabled>\r\n    </TimeTrigger>\r\n\
         \x20 </Triggers>\r\n\
         \x20 <Principals>\r\n    <Principal id=\"Author\">\r\n      <UserId>{user}</UserId>\r\n\
         \x20     <LogonType>InteractiveToken</LogonType>\r\n\
         \x20     <RunLevel>LeastPrivilege</RunLevel>\r\n    </Principal>\r\n  </Principals>\r\n\
         \x20 <Settings>\r\n\
         \x20   <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
         \x20   <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
         \x20   <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
         \x20   <AllowHardTerminate>true</AllowHardTerminate>\r\n\
         \x20   <StartWhenAvailable>true</StartWhenAvailable>\r\n\
         \x20   <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
         \x20   <Enabled>true</Enabled>\r\n\
         \x20   <Hidden>false</Hidden>\r\n\
         \x20   <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
         \x20 </Settings>\r\n\
         \x20 <Actions Context=\"Author\">\r\n    <Exec>\r\n\
         \x20     <Command>{}</Command>\r\n      <Arguments>{ARGUMENTS}</Arguments>\r\n    </Exec>\r\n  </Actions>\r\n\
         </Task>\r\n",
        escape(&windows_path(exe))
    )
}

/// The bytes `schtasks /XML` reads: UTF-16 little endian with a byte order mark.
#[must_use]
pub fn utf16_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// The user the task is for: `DOMAIN\name` from the environment.
#[must_use]
pub fn current_user() -> String {
    let name = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => format!("{domain}\\{name}"),
        _ => name,
    }
}

/// The `schtasks` arguments that create or replace the task from the definition in `xml`.
#[must_use]
pub fn create_args(xml: &Path) -> Vec<String> {
    [
        "/Create",
        "/XML",
        &xml.display().to_string(),
        "/TN",
        TASK_NAME,
        "/F",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn query_args() -> Vec<String> {
    ["/Query", "/TN", TASK_NAME].map(str::to_owned).to_vec()
}

fn delete_args() -> Vec<String> {
    ["/Delete", "/TN", TASK_NAME, "/F"]
        .map(str::to_owned)
        .to_vec()
}

fn end_args() -> Vec<String> {
    ["/End", "/TN", TASK_NAME].map(str::to_owned).to_vec()
}

fn run_args() -> Vec<String> {
    ["/Run", "/TN", TASK_NAME].map(str::to_owned).to_vec()
}

/// Whether the task exists.
///
/// # Errors
///
/// Fails when `schtasks` cannot run.
pub fn is_installed(scheduler: &dyn Scheduler) -> Result<bool> {
    Ok(scheduler.schtasks(&query_args())?.0)
}

/// Stops a run of the task that is going on; `false` when none was running or the task does not exist.
///
/// # Errors
///
/// Fails when `schtasks` cannot run.
pub fn stop_run(scheduler: &dyn Scheduler) -> Result<bool> {
    Ok(scheduler.schtasks(&end_args())?.0)
}

/// Starts the task now, so the tick does not wait for its next turn; `false` when the task does not exist.
///
/// # Errors
///
/// Fails when `schtasks` cannot run.
pub fn start_run(scheduler: &dyn Scheduler) -> Result<bool> {
    Ok(scheduler.schtasks(&run_args())?.0)
}

/// Creates the task, or replaces it when it exists.
///
/// # Errors
///
/// Fails when `schtasks` cannot run or refuses.
pub fn install(
    scheduler: &dyn Scheduler,
    exe: &Path,
    user: &str,
    xml_dir: &Path,
) -> Result<ScheduleReport> {
    let (existed, _) = scheduler.schtasks(&query_args())?;
    let xml = xml_dir.join("tick-task.xml");
    std::fs::write(&xml, utf16_with_bom(&task_xml(exe, user)))
        .with_context(|| format!("writing {}", xml.display()))?;
    let result = scheduler.schtasks(&create_args(&xml));
    drop(std::fs::remove_file(&xml));
    let (created, text) = result?;
    if !created {
        bail!("`schtasks /Create` refused: {text}");
    }
    Ok(ScheduleReport {
        task: TASK_NAME,
        change: if existed {
            Change::Replaced
        } else {
            Change::Created
        },
        command: Some(task_command(exe)),
    })
}

/// Removes the task, ending the loop it runs first; nothing to do when it does not exist.
///
/// # Errors
///
/// Fails when `schtasks` cannot run or refuses.
pub fn uninstall(scheduler: &dyn Scheduler) -> Result<ScheduleReport> {
    let (exists, _) = scheduler.schtasks(&query_args())?;
    if !exists {
        return Ok(ScheduleReport {
            task: TASK_NAME,
            change: Change::Absent,
            command: None,
        });
    }
    stop_run(scheduler)?;
    let (removed, text) = scheduler.schtasks(&delete_args())?;
    if !removed {
        bail!("`schtasks /Delete` refused: {text}");
    }
    Ok(ScheduleReport {
        task: TASK_NAME,
        change: Change::Removed,
        command: None,
    })
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use std::cell::RefCell;

    use super::*;

    struct Fake {
        exists: bool,
        refuse: bool,
        calls: RefCell<Vec<Vec<String>>>,
        xml: RefCell<Option<Vec<u8>>>,
    }

    impl Fake {
        fn new(exists: bool, refuse: bool) -> Self {
            Self {
                exists,
                refuse,
                calls: RefCell::new(Vec::new()),
                xml: RefCell::new(None),
            }
        }

        fn verbs(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|call| call[0].clone())
                .collect()
        }
    }

    impl Scheduler for Fake {
        fn schtasks(&self, args: &[String]) -> Result<(bool, String)> {
            self.calls.borrow_mut().push(args.to_vec());
            if args[0] == "/Create" {
                *self.xml.borrow_mut() = std::fs::read(&args[2]).ok();
            }
            Ok(match args[0].as_str() {
                "/Query" => (self.exists, String::new()),
                _ => (!self.refuse, "ERROR: Access is denied.".to_owned()),
            })
        }
    }

    #[test]
    fn the_task_is_created_from_an_xml_file() {
        let args = create_args(Path::new("C:/t/tick-task.xml"));
        assert_eq!(
            args,
            [
                "/Create",
                "/XML",
                "C:/t/tick-task.xml",
                "/TN",
                "headwork tick",
                "/F"
            ],
            "no /RU: the current user, no admin"
        );
    }

    #[test]
    fn the_xml_has_a_logon_trigger_a_watchdog_and_no_limits() {
        let xml = task_xml(
            Path::new("C:/Users/me/.local/bin/headworkw.exe"),
            "PC\\me & co",
        );
        for part in [
            "<LogonTrigger>\r\n      <Enabled>true</Enabled>\r\n      <UserId>PC\\me &amp; co</UserId>",
            "<Interval>PT5M</Interval>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<Command>C:\\Users\\me\\.local\\bin\\headworkw.exe</Command>",
            "<Arguments>tick --loop</Arguments>",
        ] {
            assert!(xml.contains(part), "{part}\n{xml}");
        }
        assert!(!xml.contains("<Duration>"), "the repetition has no end");
    }

    #[test]
    fn the_xml_is_written_as_utf16_with_a_byte_order_mark() {
        let bytes = utf16_with_bom("<a>é</a>");
        assert_eq!(bytes[..2], [0xff, 0xfe], "bom");
        assert_eq!(bytes[2..6], [b'<', 0, b'a', 0], "little endian units");
        assert_eq!(
            bytes.len(),
            2 + 2 * "<a>é</a>".chars().count(),
            "two bytes each"
        );
    }

    #[test]
    fn install_creates_or_replaces_and_reports_which() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new("C:/h.exe");
        let fresh = Fake::new(false, false);
        assert_eq!(
            install(&fresh, exe, "PC\\me", dir.path()).unwrap().change,
            Change::Created,
            "fresh"
        );
        assert_eq!(fresh.verbs(), ["/Query", "/Create"], "calls");
        let sent = fresh.xml.borrow().clone().unwrap();
        assert_eq!(sent[..2], [0xff, 0xfe], "the file schtasks read was UTF-16");
        assert!(!dir.path().join("tick-task.xml").exists(), "cleaned up");
        let again = Fake::new(true, false);
        let report = install(&again, exe, "PC\\me", dir.path()).unwrap();
        assert_eq!(report.change, Change::Replaced, "again");
        assert_eq!(
            report.command.as_deref(),
            Some("\"C:\\h.exe\" tick --loop"),
            "command"
        );
        let refused = install(&Fake::new(false, true), exe, "PC\\me", dir.path()).unwrap_err();
        assert!(
            refused.to_string().contains("Access is denied"),
            "{refused}"
        );
    }

    #[test]
    fn uninstall_removes_only_an_existing_task() {
        let absent = Fake::new(false, false);
        assert_eq!(uninstall(&absent).unwrap().change, Change::Absent, "absent");
        assert_eq!(absent.verbs(), ["/Query"], "nothing deleted");
        let present = Fake::new(true, false);
        assert_eq!(
            uninstall(&present).unwrap().change,
            Change::Removed,
            "present"
        );
        assert_eq!(
            present.verbs(),
            ["/Query", "/End", "/Delete"],
            "the running loop ended, then deleted"
        );
        assert!(uninstall(&Fake::new(true, true)).is_err(), "refused");
    }

    #[test]
    fn the_installed_program_wins_when_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("headwork.exe");
        let current = Path::new("S:/build/headwork.exe");
        assert_eq!(program(&installed, current), current, "not installed");
        std::fs::write(&installed, b"").unwrap();
        assert_eq!(program(&installed, current), installed, "installed");
    }
}
