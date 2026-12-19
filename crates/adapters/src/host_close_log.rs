//! The machine-wide record of every command that closes something in the terminal host.
//!
//! A Zellij session or a wmux surface that ends leaves no trace of who ended it. Each closing command (see
//! [`headwork_core::test_guard::zellij_closes`] and [`headwork_core::test_guard::wmux_ends`]) appends a line to
//! `host-closes.log` in the machine's local data folder before it runs and a second line with the outcome after it. The
//! file does not depend on `HEADWORK_HOME`, so a process with a scratch home is recorded too. A command a process under
//! a test runner sends (a fake runner, a `hw-test-*` session, a refusal the test provokes; refusals are also in
//! `refused-kills.log`) goes to `host-closes.log` in the tests' temporary root instead, so the machine's file keeps the
//! real closes; [`LOG_PATH_VAR`] overrides both. It rotates at 1 MiB to
//! `host-closes.log.1`. A failed write goes to stderr and never fails the close.

use std::io::Write as _;
use std::panic::Location;
use std::path::{Path, PathBuf};

use headwork_core::test_guard;

/// The log's file name.
pub const LOG_NAME: &str = "host-closes.log";

/// Overrides the log's full path; the tests point it at a temporary folder.
pub const LOG_PATH_VAR: &str = "HEADWORK_HOST_CLOSE_LOG";

/// The size at which the log is moved to `host-closes.log.1`.
pub const ROTATE_AT: u64 = 1024 * 1024;

/// The log's path: [`LOG_PATH_VAR`] when set, else `headwork/host-closes.log` in the local data folder.
///
/// That folder is `%LOCALAPPDATA%` on Windows, `~/Library/Application Support` on macOS, and `$XDG_DATA_HOME` or
/// `~/.local/share` elsewhere.
#[must_use]
pub fn log_path() -> Option<PathBuf> {
    let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = env(LOG_PATH_VAR) {
        return Some(PathBuf::from(path));
    }
    let base = if cfg!(windows) {
        env("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        env("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    };
    base.map(|base| base.join("headwork").join(LOG_NAME))
}

/// `YYYY-MM-DDTHH:MM:SSZ` for `secs` since the unix epoch.
#[must_use]
pub fn utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rest = secs % 86_400;
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

fn now() -> String {
    utc(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs()))
}

fn append(path: Option<&Path>, line: &str) {
    let Some(path) = path else {
        return;
    };
    let written = (|| {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::metadata(path).is_ok_and(|meta| meta.len() >= ROTATE_AT) {
            let mut old = path.as_os_str().to_owned();
            old.push(".1");
            drop(std::fs::remove_file(&old));
            std::fs::rename(path, &old)?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(line.as_bytes())
    })();
    if let Err(error) = written {
        drop(std::io::stderr().write_all(
            format!("headwork host-close log: could not write ({error}): {line}").as_bytes(),
        ));
    }
}

fn clean(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// A closing command that was logged; [`Closing::finish`] appends its outcome.
#[derive(Debug)]
pub struct Closing {
    host: &'static str,
    command: String,
    pid: u32,
    path: Option<PathBuf>,
}

impl Closing {
    /// Appends the line for a closing command about to run (or refused, when `refusal` is given): the time, the host
    /// and the command, the Rust caller, this process's pid and argv, its ancestry (pid and image, nearest first),
    /// `HEADWORK_HOME`, whether `HEADWORK_TEST_TMP` is set, the guard's under-test verdict and the refusal.
    #[must_use]
    pub fn begin(
        host: &'static str,
        command: &str,
        caller: &Location<'_>,
        refusal: Option<&str>,
    ) -> Self {
        let redirect = std::env::var_os(LOG_PATH_VAR).is_none();
        Self::start(log_path(), redirect, host, command, caller, refusal)
    }

    /// [`Closing::begin`] writing to `path` (none writes nothing).
    #[must_use]
    pub fn begin_at(
        path: Option<PathBuf>,
        host: &'static str,
        command: &str,
        caller: &Location<'_>,
        refusal: Option<&str>,
    ) -> Self {
        Self::start(path, false, host, command, caller, refusal)
    }

    fn start(
        path: Option<PathBuf>,
        redirect_tests: bool,
        host: &'static str,
        command: &str,
        caller: &Location<'_>,
        refusal: Option<&str>,
    ) -> Self {
        let pid = std::process::id();
        let table = crate::test_guard::read_table();
        let under_test = test_guard::under_test(&table, pid, &crate::test_guard::read_spawned());
        let chain = test_guard::ancestry(&table, pid);
        let argv = chain
            .first()
            .map_or_else(String::new, |process| process.argv.join(" "));
        let ancestry = chain
            .iter()
            .map(|process| format!("{}:{}", process.pid, process.image))
            .collect::<Vec<_>>()
            .join(",");
        let path = if redirect_tests && under_test {
            crate::test_guard::tmp_root().map(|root| root.join(LOG_NAME))
        } else {
            path
        };
        let home = std::env::var("HEADWORK_HOME").unwrap_or_default();
        let test_tmp = std::env::var_os("HEADWORK_TEST_TMP").is_some_and(|value| !value.is_empty());
        let line = [
            now(),
            "close".to_owned(),
            host.to_owned(),
            clean(command),
            format!("caller={caller}"),
            format!("pid={pid}"),
            format!("argv={}", clean(&argv)),
            format!("ancestry={}", clean(&ancestry)),
            format!("HEADWORK_HOME={}", clean(&home)),
            format!(
                "HEADWORK_TEST_TMP={}",
                if test_tmp { "set" } else { "unset" }
            ),
            format!("under_test={}", if under_test { "yes" } else { "no" }),
            format!("refused={}", refusal.map_or_else(|| "no".to_owned(), clean)),
        ]
        .join("\t")
            + "\n";
        append(path.as_deref(), &line);
        Self {
            host,
            command: command.to_owned(),
            pid,
            path,
        }
    }

    /// Appends the outcome line, keyed by the pid: `ok`, `refused` or the error.
    pub fn finish<T, E: std::fmt::Display>(self, outcome: &Result<T, E>) {
        let text = match outcome {
            Ok(_) => "ok".to_owned(),
            Err(error) => format!("error: {error}"),
        };
        let line = [
            now(),
            "outcome".to_owned(),
            self.host.to_owned(),
            clean(&self.command),
            format!("pid={}", self.pid),
            clean(&text),
        ]
        .join("\t")
            + "\n";
        append(self.path.as_deref(), &line);
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "tests fail loudly"
)]
mod tests {
    use super::*;

    #[test]
    fn utc_formats_known_instants() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_766_134_056), "2025-12-19T08:47:36Z");
        assert_eq!(utc(1_797_670_056), "2026-12-19T08:47:36Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    fn lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_closing_command_writes_a_start_and_an_outcome_line() {
        let dir = crate::test_tmp::tempdir();
        let path = dir.path().join("sub/host-closes.log");
        let closing = Closing::begin_at(
            Some(path.clone()),
            "zellij",
            "kill-session\theadwork-control",
            Location::caller(),
            None,
        );
        closing.finish(&Err::<(), _>("boom"));
        let written = lines(&path);
        assert_eq!(written.len(), 2, "{written:?}");
        let start: Vec<&str> = written[0].split('\t').collect();
        assert_eq!(
            &start[1..4],
            ["close", "zellij", "kill-session headwork-control"]
        );
        assert!(start[4].starts_with("caller="), "{start:?}");
        assert!(
            start[5].starts_with(&format!("pid={}", std::process::id())),
            "{start:?}"
        );
        assert!(start.contains(&"refused=no"), "{start:?}");
        assert!(
            start
                .iter()
                .any(|field| field.starts_with("ancestry=") && field.contains(':')),
            "{start:?}"
        );
        assert!(start.contains(&"HEADWORK_TEST_TMP=set"), "{start:?}");
        let done: Vec<&str> = written[1].split('\t').collect();
        assert_eq!(done[1], "outcome");
        assert_eq!(done[5], "error: boom");
    }

    #[test]
    fn a_refusal_is_recorded_and_the_file_rotates_at_the_limit() {
        let dir = crate::test_tmp::tempdir();
        let path = dir.path().join(LOG_NAME);
        Closing::begin_at(
            Some(path.clone()),
            "wmux",
            "close-pane p",
            Location::caller(),
            Some("under test"),
        )
        .finish(&Ok::<(), String>(()));
        assert!(lines(&path)[0].ends_with("refused=under test"));
        std::fs::write(&path, vec![b'x'; usize::try_from(ROTATE_AT).unwrap()]).unwrap();
        drop(Closing::begin_at(
            Some(path.clone()),
            "wmux",
            "close-pane p",
            Location::caller(),
            None,
        ));
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        assert_eq!(std::fs::metadata(&old).unwrap().len(), ROTATE_AT);
        assert_eq!(lines(&path).len(), 1);
    }

    #[test]
    fn an_unwritable_path_never_panics() {
        let dir = crate::test_tmp::tempdir();
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, "x").unwrap();
        Closing::begin_at(
            Some(blocked.join("log")),
            "zellij",
            "quit",
            Location::caller(),
            None,
        )
        .finish(&Ok::<(), String>(()));
    }
}
