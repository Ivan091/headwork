//! Sandbox homes: throwaway headwork homes a worker runs a dev build against (`headwork dev init`).
//!
//! A home is a sandbox by its path alone, so no config inside it can switch the sandbox off: its path holds the segments
//! `target`, `headwork-dev` and one name after them, the build-output folder of a checkout, which git ignores. Over a
//! sandbox the binary runs only commands that stay inside the store and acts as the user there; the guard rule
//! `worker-admin` lets a worker point `HEADWORK_HOME` at one (`docs/decisions/2026-12-06-sandbox-homes.md`).
//!
//! An eval home (`headwork eval init`) is the second class told by its path, `target/headwork-eval/<name>`. There the
//! real lifecycle runs (spawn, launch, hooks, tick, close, reap), but only over projects, worktrees and origins inside
//! the home, in its own terminal session, ending only processes its store recorded
//! (`docs/decisions/2026-12-26-eval-homes.md`).

/// The folder under a checkout's `target/` that holds its sandbox homes.
pub const SANDBOX_DIR: &str = "headwork-dev";

/// The folder under a checkout's `target/` that holds its eval homes.
pub const EVAL_DIR: &str = "headwork-eval";

/// The prefix of the terminal session of an eval home, before the home's name.
pub const EVAL_SESSION_PREFIX: &str = "hw-eval-";

/// Whether `path` names a sandbox home.
///
/// It is written out in full, with `/` or `\` between segments, no `.` or `..` segment and no shell expansion (`$`,
/// `` ` ``, `~`, `%`, `*`, `?`), and somewhere in it the segments `target`, [`SANDBOX_DIR`] and one more, which is the
/// home itself (`.../target/headwork-dev/demo`). A trailing separator is allowed; deeper folders below the home are not,
/// so the home's own files are never taken for another home.
#[must_use]
pub fn is_sandbox_home(path: &str) -> bool {
    home_name(path, SANDBOX_DIR).is_some()
}

/// Whether `path` names an eval home.
///
/// It is written as [`is_sandbox_home`] asks, under [`EVAL_DIR`], with a name of lowercase letters, digits and inner
/// hyphens, so the name is also a terminal session's ([`eval_session`]) as it stands.
#[must_use]
pub fn is_eval_home(path: &str) -> bool {
    eval_name(path).is_some()
}

/// Whether `path` lies directly under [`EVAL_DIR`] without being an eval home: a name [`is_eval_home`] does not take.
/// Such a home is refused, never run as an ordinary one.
#[must_use]
pub fn is_misnamed_eval_home(path: &str) -> bool {
    let segments: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .collect();
    matches!(segments.as_slice(), [.., "target", dir, _] if *dir == EVAL_DIR) && !is_eval_home(path)
}

/// The one terminal session of the eval home at `path`, `hw-eval-<name>`; `None` for any other path.
#[must_use]
pub fn eval_session(path: &str) -> Option<String> {
    eval_name(path).map(|name| format!("{EVAL_SESSION_PREFIX}{name}"))
}

fn eval_name(path: &str) -> Option<&str> {
    home_name(path, EVAL_DIR).filter(|name| {
        !name.starts_with('-')
            && !name.ends_with('-')
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// The folder a git remote's `url` names on this machine, or `None` when git would reach it another way: over a network
/// (`https://`, `ssh://`, `git@host:path`) or through a remote helper (`ext::`).
///
/// `windows` says whether `C:/x` is a drive path; elsewhere git reads it as the host `C`.
#[must_use]
pub fn local_remote(url: &str, windows: bool) -> Option<&str> {
    let has_drive = |text: &str| {
        let mut chars = text.chars();
        windows
            && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.next() == Some(':')
            && matches!(chars.next(), Some('/' | '\\'))
    };
    if let Some(path) = url.strip_prefix("file://") {
        return match path.strip_prefix('/') {
            Some(rest) if has_drive(rest) => Some(rest),
            Some(_) => Some(path),
            None => None,
        };
    }
    if url.is_empty() || url.contains("::") || url.contains("://") {
        return None;
    }
    if has_drive(url) {
        return Some(url);
    }
    let first = url.split(['/', '\\']).next().unwrap_or(url);
    (!first.contains(':')).then_some(url)
}

/// The name of the home `path` names under `target/<folder>/`, by the rules of [`is_sandbox_home`].
fn home_name<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    if path.is_empty() || path.contains(['$', '`', '~', '%', '*', '?', '\n', '\r', '\0']) {
        return None;
    }
    let segments: Vec<&str> = path.split(['/', '\\']).collect();
    let trimmed = match segments.split_last() {
        Some((&"", rest)) => rest,
        _ => segments.as_slice(),
    };
    if trimmed
        .iter()
        .any(|segment| *segment == "." || *segment == "..")
    {
        return None;
    }
    match trimmed {
        [.., target, dir, name]
            if *target == "target"
                && *dir == folder
                && !name.is_empty()
                && !name.starts_with('.') =>
        {
            Some(name)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{eval_session, is_eval_home, is_misnamed_eval_home, is_sandbox_home, local_remote};

    #[test]
    fn eval_paths() {
        let table = [
            ("/work/headwork/target/headwork-eval/demo", true, false),
            ("/work/headwork/target/headwork-eval/demo/", true, false),
            ("target/headwork-eval/case-1", true, false),
            (
                "S:\\Code\\headwork\\target\\headwork-eval\\demo",
                true,
                false,
            ),
            ("C:/Code/headwork/target/headwork-eval/demo", true, false),
            ("/x/target/headwork-eval", false, false),
            ("/x/target/headwork-eval/", false, false),
            ("/x/target/headwork-eval/demo/sub", false, false),
            ("/x/target/headwork-eval/Demo", false, true),
            ("/x/target/headwork-eval/de_mo", false, true),
            ("/x/target/headwork-eval/de mo", false, true),
            ("/x/target/headwork-eval/-demo", false, true),
            ("/x/target/headwork-eval/demo-", false, true),
            ("/x/target/headwork-eval/.headwork", false, true),
            ("/x/target/headwork-eval/..", false, true),
            ("/x/target/headwork-eval/d*", false, true),
            ("/x/target/headwork-eval/../../.headwork", false, false),
            ("/x/target/../target/headwork-eval/demo", false, true),
            ("$HOME/x/target/headwork-eval/demo", false, true),
            ("~/x/target/headwork-eval/demo", false, true),
            ("/x/target/headwork-dev/demo", false, false),
            ("/x/targets/headwork-eval/demo", false, false),
            ("/x/target/headwork-eval2/demo", false, false),
            ("/Users/me/.headwork", false, false),
            ("", false, false),
        ];
        for (path, eval, misnamed) in table {
            assert_eq!(is_eval_home(path), eval, "is_eval_home({path:?})");
            assert_eq!(
                is_misnamed_eval_home(path),
                misnamed,
                "is_misnamed_eval_home({path:?})"
            );
            assert!(
                !(eval && is_sandbox_home(path)),
                "{path:?} is of one class at most"
            );
        }
    }

    #[test]
    fn an_eval_home_names_its_terminal_session() {
        assert_eq!(
            eval_session("/x/target/headwork-eval/case-1").as_deref(),
            Some("hw-eval-case-1")
        );
        assert_eq!(eval_session("/x/target/headwork-dev/case-1"), None);
    }

    #[test]
    fn only_a_remote_on_this_machine_has_a_folder() {
        let table = [
            ("/x/origin.git", false, Some("/x/origin.git")),
            ("../origin.git", false, Some("../origin.git")),
            ("file:///x/origin.git", false, Some("/x/origin.git")),
            ("file:///C:/x/origin.git", true, Some("C:/x/origin.git")),
            ("C:/x/origin.git", true, Some("C:/x/origin.git")),
            ("C:\\x\\origin.git", true, Some("C:\\x\\origin.git")),
            ("C:/x/origin.git", false, None),
            ("C:x/origin.git", true, None),
            ("file://host/x/origin.git", false, None),
            ("git@github.com:me/x.git", true, None),
            ("host:x.git", false, None),
            ("https://github.com/me/x.git", true, None),
            ("ssh://git@github.com/me/x.git", false, None),
            ("ext::sh -c x", false, None),
            ("", false, None),
        ];
        for (url, windows, expected) in table {
            assert_eq!(
                local_remote(url, windows),
                expected,
                "local_remote({url:?}, {windows})"
            );
        }
    }

    #[test]
    fn sandbox_paths() {
        let table = [
            (
                "/Users/me/Work/.worktrees/headwork/x/target/headwork-dev/demo",
                true,
            ),
            (
                "/Users/me/Work/.worktrees/headwork/x/target/headwork-dev/demo/",
                true,
            ),
            ("target/headwork-dev/demo", true),
            ("S:\\Code\\headwork\\target\\headwork-dev\\demo", true),
            ("C:/Code/headwork/target/headwork-dev/demo", true),
            ("/x/target/headwork-dev", false),
            ("/x/target/headwork-dev/", false),
            ("/x/target/headwork-dev/demo/sub", false),
            ("/x/target/headwork-dev/.headwork", false),
            ("/x/target/headwork-dev/../../.headwork", false),
            ("/x/target/headwork-dev/./demo", false),
            ("/x/target/../target/headwork-dev/demo", false),
            ("$HOME/x/target/headwork-dev/demo", false),
            ("~/x/target/headwork-dev/demo", false),
            ("%USERPROFILE%/target/headwork-dev/demo", false),
            ("/x/target/headwork-dev/d*", false),
            ("/Users/me/.headwork", false),
            ("/x/targets/headwork-dev/demo", false),
            ("/x/target/headwork-dev2/demo", false),
            ("", false),
        ];
        for (path, expected) in table {
            assert_eq!(is_sandbox_home(path), expected, "is_sandbox_home({path:?})");
        }
    }
}
