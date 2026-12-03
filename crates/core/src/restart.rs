//! What `headwork restart` decides on: which running programs are headwork's own tick and dashboard, and which
//! programs hold a task's folder. Pure: the binary reads the processes and acts on the answer.

use serde::Serialize;

/// A running program as `restart` sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// Its id.
    pub pid: u32,
    /// The id of the process that started it, when the system tells.
    pub parent: Option<u32>,
    /// The program image, such as `headwork.exe`.
    pub image: String,
    /// Its arguments, the program first.
    pub args: Vec<String>,
    /// Its working folder, when the system tells.
    pub cwd: Option<String>,
}

/// The kinds of long-running headwork process a restart stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonKind {
    /// `headwork tick`, run by the scheduled task.
    Tick,
    /// `headwork dash`, the web dashboard.
    Dash,
}

impl DaemonKind {
    /// Its command word.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Tick => "tick",
            Self::Dash => "dash",
        }
    }
}

/// A headwork process a restart ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Daemon {
    /// Its id.
    pub pid: u32,
    /// What it runs.
    pub kind: DaemonKind,
}

/// A program holding a task's folder: it runs there, or has the folder in its command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Holder {
    /// The task that owns the folder.
    pub task: String,
    /// The folder.
    pub folder: String,
    /// The holder's id.
    pub pid: u32,
    /// The holder's program.
    pub image: String,
}

fn stem(image: &str) -> String {
    let lower = image.to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

/// The path with `/` separators, no trailing separator, in lower case, so two spellings of one folder compare equal.
#[must_use]
pub fn normalized(path: &str) -> String {
    let slashed = path.replace('\\', "/").to_lowercase();
    slashed
        .strip_prefix("//?/")
        .unwrap_or(&slashed)
        .trim_end_matches('/')
        .to_owned()
}

fn inside(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The headwork tick and dashboard processes to end: never `own` or any of its ancestors, and never an MCP server or
/// a session's launcher, which the park already ended.
#[must_use]
pub fn daemons(seen: &[Seen], own: u32) -> Vec<Daemon> {
    let mut protected = vec![own];
    let mut next = seen.iter().find(|s| s.pid == own).and_then(|s| s.parent);
    while let Some(pid) = next {
        if protected.contains(&pid) {
            break;
        }
        protected.push(pid);
        next = seen.iter().find(|s| s.pid == pid).and_then(|s| s.parent);
    }
    seen.iter()
        .filter(|s| !protected.contains(&s.pid) && stem(&s.image) == "headwork")
        .filter_map(|s| {
            let kind = match s
                .args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))?
                .as_str()
            {
                "tick" => DaemonKind::Tick,
                "dash" => DaemonKind::Dash,
                _ => return None,
            };
            Some(Daemon { pid: s.pid, kind })
        })
        .collect()
}

/// The programs holding one of `folders` (task name, path): those running in it or below it, or naming it in their
/// command line. `except` are never named: the restart itself and the programs it just ended.
#[must_use]
pub fn holders(folders: &[(String, String)], seen: &[Seen], except: &[u32]) -> Vec<Holder> {
    let mut found = Vec::new();
    for (task, folder) in folders {
        let wanted = normalized(folder);
        if wanted.is_empty() {
            continue;
        }
        for process in seen.iter().filter(|s| !except.contains(&s.pid)) {
            let in_cwd = process
                .cwd
                .as_deref()
                .is_some_and(|cwd| inside(&normalized(cwd), &wanted));
            let in_args = process
                .args
                .iter()
                .any(|arg| normalized(arg).contains(&wanted));
            if in_cwd || in_args {
                found.push(Holder {
                    task: task.clone(),
                    folder: folder.clone(),
                    pid: process.pid,
                    image: process.image.clone(),
                });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(pid: u32, parent: Option<u32>, image: &str, args: &[&str], cwd: Option<&str>) -> Seen {
        Seen {
            pid,
            parent,
            image: image.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: cwd.map(str::to_owned),
        }
    }

    #[test]
    fn ticks_and_dashboards_are_daemons_but_not_the_restart_or_its_ancestors() {
        let all = [
            seen(1, None, "headwork.exe", &["headwork", "restart"], None),
            seen(2, Some(1), "headwork.exe", &["headwork", "tick"], None),
            seen(
                3,
                None,
                "headwork.exe",
                &["headwork", "dash", "--port", "1"],
                None,
            ),
            seen(4, None, "headwork.exe", &["headwork", "mcp"], None),
            seen(5, None, "claude.exe", &["claude", "tick"], None),
            seen(6, Some(7), "headwork.exe", &["headwork", "tick"], None),
            seen(
                7,
                Some(1),
                "headwork.exe",
                &["headwork", "dash", "--home", "x"],
                None,
            ),
        ];
        let found = daemons(&all, 1);
        let pids: Vec<u32> = found.iter().map(|d| d.pid).collect();
        assert_eq!(pids, vec![2, 3, 6, 7], "{found:?}");
        let under_tick = daemons(&all, 2);
        assert!(
            under_tick.iter().all(|d| d.pid != 2 && d.pid != 1),
            "{under_tick:?}"
        );
    }

    #[test]
    fn a_holder_runs_in_the_folder_or_names_it() {
        let folders = [("p-a".to_owned(), "S:/Code/p/p-a".to_owned())];
        let all = [
            seen(
                10,
                None,
                "bash.exe",
                &["bash"],
                Some("S:\\Code\\p\\p-a\\crates"),
            ),
            seen(
                11,
                None,
                "cargo.exe",
                &[
                    "cargo",
                    "build",
                    "--manifest-path",
                    "s:\\code\\p\\p-a\\Cargo.toml",
                ],
                None,
            ),
            seen(12, None, "bash.exe", &["bash"], Some("S:/Code/p/p-ab")),
            seen(13, None, "bash.exe", &["bash"], Some("S:/Code/p/p-a")),
        ];
        let found = holders(&folders, &all, &[13]);
        let pids: Vec<u32> = found.iter().map(|h| h.pid).collect();
        assert_eq!(pids, vec![10, 11], "{found:?}");
    }
}
