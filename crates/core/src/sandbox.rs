//! Sandbox homes: throwaway headwork homes a worker runs a dev build against (`headwork dev init`).
//!
//! A home is a sandbox by its path alone, so no config inside it can switch the sandbox off: its path holds the segments
//! `target`, `headwork-dev` and one name after them, the build-output folder of a checkout, which git ignores. Over a
//! sandbox the binary runs only commands that stay inside the store and acts as the user there; the guard rule
//! `worker-admin` lets a worker point `HEADWORK_HOME` at one (`docs/decisions/2026-12-06-sandbox-homes.md`).

/// The folder under a checkout's `target/` that holds its sandbox homes.
pub const SANDBOX_DIR: &str = "headwork-dev";

/// Whether `path` names a sandbox home.
///
/// It is written out in full, with `/` or `\` between segments, no `.` or `..` segment and no shell expansion (`$`,
/// `` ` ``, `~`, `%`, `*`, `?`), and somewhere in it the segments `target`, [`SANDBOX_DIR`] and one more, which is the
/// home itself (`.../target/headwork-dev/demo`). A trailing separator is allowed; deeper folders below the home are not,
/// so the home's own files are never taken for another home.
#[must_use]
pub fn is_sandbox_home(path: &str) -> bool {
    if path.is_empty() || path.contains(['$', '`', '~', '%', '*', '?', '\n', '\r', '\0']) {
        return false;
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
        return false;
    }
    match trimmed {
        [.., target, dir, name] => {
            *target == "target" && *dir == SANDBOX_DIR && !name.is_empty() && !name.starts_with('.')
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_sandbox_home;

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
