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

fn names_folder(arg: &str, folder: &str) -> bool {
    let text = normalized(arg);
    text.match_indices(folder).any(|(at, _)| {
        let before = text.get(..at).and_then(|head| head.chars().next_back());
        let after = text.get(at + folder.len()..).unwrap_or_default();
        before.is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
            && (after.is_empty() || after.starts_with('/'))
    })
}

fn home_of(args: &[String]) -> Option<String> {
    args.iter().enumerate().find_map(|(at, arg)| {
        arg.strip_prefix("--home=").map(str::to_owned).or_else(|| {
            (arg == "--home")
                .then(|| args.get(at + 1).cloned())
                .flatten()
        })
    })
}

/// The headwork tick and dashboard processes to end.
///
/// Never `own` or any of its ancestors, never an MCP server or a session's launcher (the park already ended them), and
/// never one that names another headwork home than `home`. The windowless launcher `headworkw` counts, and comes first: it
/// keeps `tick --loop` running, so it must be gone before the loop it supervises is ended.
#[must_use]
pub fn daemons(seen: &[Seen], own: u32, home: &str) -> Vec<Daemon> {
    let home = normalized(home);
    let mut protected = vec![own];
    let mut next = seen.iter().find(|s| s.pid == own).and_then(|s| s.parent);
    while let Some(pid) = next {
        if protected.contains(&pid) {
            break;
        }
        protected.push(pid);
        next = seen.iter().find(|s| s.pid == pid).and_then(|s| s.parent);
    }
    let mut found: Vec<(bool, Daemon)> = seen
        .iter()
        .filter(|s| {
            !protected.contains(&s.pid)
                && matches!(stem(&s.image).as_str(), "headwork" | "headworkw")
        })
        .filter(|s| home_of(&s.args).is_none_or(|other| normalized(&other) == home))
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
            Some((stem(&s.image) != "headworkw", Daemon { pid: s.pid, kind }))
        })
        .collect();
    found.sort_by_key(|(not_launcher, _)| *not_launcher);
    found.into_iter().map(|(_, daemon)| daemon).collect()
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
            let in_args = process.args.iter().any(|arg| names_folder(arg, &wanted));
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
    fn the_launcher_that_supervises_the_loop_is_ended_first() {
        let all = [
            seen(1, None, "headwork.exe", &["headwork", "restart"], None),
            seen(
                2,
                Some(3),
                "headwork.exe",
                &["headwork", "tick", "--loop"],
                None,
            ),
            seen(
                3,
                None,
                "headworkw.exe",
                &["headworkw", "tick", "--loop"],
                None,
            ),
        ];
        let pids: Vec<u32> = daemons(&all, 1, "s:/h").iter().map(|d| d.pid).collect();
        assert_eq!(pids, vec![3, 2], "the supervisor before the loop");
    }

    #[test]
    fn ticks_and_dashboards_are_daemons() {
        let all = [
            seen(1, None, "headwork.exe", &["headwork", "restart"], None),
            seen(2, None, "headwork.exe", &["headwork", "tick"], None),
            seen(
                3,
                None,
                "headwork.exe",
                &["headwork", "dash", "--port", "1"],
                None,
            ),
            seen(4, None, "headwork.exe", &["headwork", "mcp"], None),
            seen(5, None, "claude.exe", &["claude", "tick"], None),
            seen(
                6,
                None,
                "HEADWORK",
                &["headwork", "tick", "--home", "S:\\h"],
                None,
            ),
            seen(
                7,
                None,
                "headwork.exe",
                &["headwork", "tick", "--home=D:/other"],
                None,
            ),
            seen(
                8,
                None,
                "headwork.exe",
                &["headwork", "tick", "--home", "D:/other"],
                None,
            ),
        ];
        let found = daemons(&all, 1, "s:/h/");
        let pids: Vec<u32> = found.iter().map(|d| d.pid).collect();
        assert_eq!(pids, vec![2, 3, 6], "{found:?}");
        assert_eq!(found[1].kind, DaemonKind::Dash);
    }

    #[test]
    fn the_restart_and_every_ancestor_are_never_ended_and_a_cycle_ends_the_walk() {
        let all = [
            seen(1, Some(2), "headwork.exe", &["headwork", "dash"], None),
            seen(2, Some(3), "headwork.exe", &["headwork", "tick"], None),
            seen(3, Some(2), "headwork.exe", &["headwork", "tick"], None),
            seen(4, Some(1), "headwork.exe", &["headwork", "restart"], None),
            seen(5, Some(4), "headwork.exe", &["headwork", "tick"], None),
        ];
        let found = daemons(&all, 4, "x");
        let pids: Vec<u32> = found.iter().map(|d| d.pid).collect();
        assert_eq!(pids, vec![5], "{found:?}");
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
                &["cargo", "--manifest-path", "s:\\code\\p\\p-a\\Cargo.toml"],
                None,
            ),
            seen(12, None, "bash.exe", &["bash"], Some("S:/Code/p/p-ab")),
            seen(13, None, "bash.exe", &["bash"], Some("S:/Code/p/p-a")),
            seen(
                14,
                None,
                "cargo.exe",
                &["cargo", "--manifest-path=S:/Code/p/p-a/Cargo.toml"],
                None,
            ),
            seen(
                15,
                None,
                "cargo.exe",
                &["cargo", "--manifest-path", "S:/Code/p/p-ab/Cargo.toml"],
                None,
            ),
            seen(
                16,
                None,
                "git.exe",
                &["git", "-C", "//?/S:/Code/p/p-a/"],
                None,
            ),
            seen(
                17,
                None,
                "git.exe",
                &["git", "-C", "S:/Code/p/x-p/p-a"],
                None,
            ),
            seen(
                18,
                None,
                "git.exe",
                &["git", "-C", "S:/Code/p/p-a-old"],
                None,
            ),
        ];
        let found = holders(&folders, &all, &[13]);
        let pids: Vec<u32> = found.iter().map(|h| h.pid).collect();
        assert_eq!(pids, vec![10, 11, 14, 16], "{found:?}");
    }

    #[test]
    fn a_main_checkout_does_not_hold_its_sibling_worktrees() {
        let folders = [("m".to_owned(), "S:/Code/headwork/headwork".to_owned())];
        let all = [
            seen(
                1,
                None,
                "cargo.exe",
                &[
                    "cargo",
                    "--manifest-path",
                    "S:/Code/headwork/headwork-foo/Cargo.toml",
                ],
                None,
            ),
            seen(
                2,
                None,
                "cargo.exe",
                &[
                    "cargo",
                    "--manifest-path",
                    "S:/Code/headwork/headwork/Cargo.toml",
                ],
                None,
            ),
        ];
        let pids: Vec<u32> = holders(&folders, &all, &[]).iter().map(|h| h.pid).collect();
        assert_eq!(pids, vec![2]);
    }

    #[test]
    fn an_empty_folder_holds_nothing() {
        let folders = [("t".to_owned(), String::new())];
        let all = [seen(1, None, "bash.exe", &["bash"], Some("S:/x"))];
        let found = holders(&folders, &all, &[]);
        assert_eq!(found.len(), 0, "{found:?}");
    }
}
