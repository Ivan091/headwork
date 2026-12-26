//! What a process running under a test runner may end or close.
//!
//! A test that hands a real pid to park, close, the exit ladder, restart or reap would end a live program of the
//! machine, and one that reaches the real Zellij could end a live session (#816). A process runs *under test* when one
//! of its ancestors is `cargo test`, `cargo nextest` or nextest's runner. Under test it may end only processes that
//! descend from that runner (or from a program a test started detached, whose parent may be gone), never one of its
//! own ancestors, and it may close only Zellij sessions named `hw-test-*`. The ancestry is read from the process
//! table, never from an environment variable: `.cargo/config.toml` sets `HEADWORK_TEST_TMP` for `cargo run` too.
//!
//! A parent link counts only while the parent started no later than its child, so a pid that a new program took over
//! after the real parent ended does not make an unrelated process look like an ancestor.

use crate::process::{START_SLACK_S, started_in_order};
use crate::reap::stem;

/// One row of the process table the guard reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// The process id.
    pub pid: u32,
    /// The parent the system recorded, if any.
    pub parent: Option<u32>,
    /// The program image, such as `cargo.exe`.
    pub image: String,
    /// When it started, in seconds since the unix epoch.
    pub started: u64,
    /// Its command line, program first; empty when it was not read.
    pub argv: Vec<String>,
}

/// A program a test started detached, recorded so a later kill of it is allowed although its parent may have ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spawned {
    /// Its process id.
    pub pid: u32,
    /// When it started, in seconds since the unix epoch.
    pub started: u64,
}

/// Why a kill under test is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The target is an ancestor of the process asking: the test runner, a shell, the gate, a terminal.
    Ancestor,
    /// The target does not descend from the test runner, nor from a program a test started detached.
    Outside,
}

impl Refusal {
    /// The refusal in words, for the error and the log.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Ancestor => "it is an ancestor of the test process",
            Self::Outside => "it does not descend from the running test runner",
        }
    }
}

/// What the guard says about ending one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillVerdict {
    /// The asking process does not run under a test runner: nothing is guarded.
    NotUnderTest,
    /// Under test, and the target may be ended (it descends from the runner, or no such process runs).
    Allowed,
    /// Under test, and the target must not be ended.
    Refused(Refusal),
}

/// Whether a process is a test runner: `cargo test`, `cargo t`, `cargo nextest`, or `cargo-nextest` itself.
///
/// The cargo subcommand is the first argument after the program that is neither a toolchain (`+stable`) nor a flag.
#[must_use]
pub fn is_runner(image: &str, argv: &[String]) -> bool {
    match stem(image).as_str() {
        "cargo-nextest" => true,
        "cargo" => argv
            .iter()
            .skip(1)
            .map(String::as_str)
            .find(|arg| !arg.starts_with('+') && !arg.starts_with('-'))
            .is_some_and(|sub| matches!(sub, "test" | "t" | "nextest")),
        _ => false,
    }
}

fn find(table: &[Process], pid: u32) -> Option<&Process> {
    table.iter().find(|process| process.pid == pid)
}

/// The process `pid` followed by its ancestors, nearest first.
///
/// The walk stops at a parent that does not run, that started after its child (the pid was reused), or that was
/// already seen.
#[must_use]
pub fn ancestry(table: &[Process], pid: u32) -> Vec<&Process> {
    let mut chain: Vec<&Process> = Vec::new();
    let Some(mut current) = find(table, pid) else {
        return chain;
    };
    chain.push(current);
    while let Some(parent) = current.parent.and_then(|parent| find(table, parent)) {
        if !started_in_order(parent.started, current.started)
            || chain.iter().any(|seen| seen.pid == parent.pid)
        {
            break;
        }
        chain.push(parent);
        current = parent;
    }
    chain
}

/// The nearest test runner among the ancestors of `me`, if `me` runs under test.
#[must_use]
pub fn runner(table: &[Process], me: u32) -> Option<&Process> {
    ancestry(table, me)
        .into_iter()
        .skip(1)
        .find(|process| is_runner(&process.image, &process.argv))
}

fn recorded(spawned: &[Spawned], process: &Process) -> bool {
    spawned.iter().any(|record| {
        record.pid == process.pid && record.started.abs_diff(process.started) <= START_SLACK_S
    })
}

/// How long before an orphan its recorded parent may have started: a pid that a test recorded hours earlier and a later
/// launcher reused is not the orphan's parent.
pub const ORPHAN_RECORD_WINDOW_S: u64 = 2 * 3_600;

/// Whether the walk up from the end of `chain` stopped because the recorded parent no longer runs, and that parent is a
/// program a test started detached that began no later than the stopped process (plus the start slack) and not more than
/// [`ORPHAN_RECORD_WINDOW_S`] before it.
fn orphan_of_recorded(table: &[Process], chain: &[&Process], spawned: &[Spawned]) -> bool {
    let Some(last) = chain.last() else {
        return false;
    };
    let Some(parent) = last.parent else {
        return false;
    };
    find(table, parent).is_none()
        && spawned.iter().any(|record| {
            record.pid == parent
                && record.started <= last.started.saturating_add(START_SLACK_S)
                && last.started.saturating_sub(record.started) <= ORPHAN_RECORD_WINDOW_S
        })
}

/// Whether `target` is one of the processes in `roots` or descends from one, a root whose process has ended included.
///
/// The kill guard of an eval home: its store's recorded processes are the roots, and only what this says yes to may be
/// ended (`docs/decisions/2026-12-26-eval-homes.md`). A target that does not run descends from nothing.
#[must_use]
pub fn descends_from(table: &[Process], target: u32, roots: &[Spawned]) -> bool {
    let chain = ancestry(table, target);
    chain.iter().any(|process| recorded(roots, process)) || orphan_of_recorded(table, &chain, roots)
}

/// Whether `me` runs under test.
///
/// A test runner is among its ancestors, or it descends from a program a test started detached (whose parent, and so
/// the link to the runner, may be gone), or its chain stops at a parent that no longer runs and that is in the spawn
/// record.
#[must_use]
pub fn under_test(table: &[Process], me: u32, spawned: &[Spawned]) -> bool {
    let chain = ancestry(table, me);
    chain.iter().enumerate().any(|(at, process)| {
        (at > 0 && is_runner(&process.image, &process.argv)) || recorded(spawned, process)
    }) || orphan_of_recorded(table, &chain, spawned)
}

/// Whether `me` may end the process `target` (and its tree).
///
/// Not under test ([`under_test`]), everything is allowed. Under test, an ancestor of `me` is refused, and so is any
/// process whose own ancestry reaches neither a test runner nor a program in `spawned` (matched by pid and start
/// time). A target that does not run is allowed: there is nothing to end.
#[must_use]
pub fn judge_kill(table: &[Process], me: u32, target: u32, spawned: &[Spawned]) -> KillVerdict {
    if !under_test(table, me, spawned) {
        return KillVerdict::NotUnderTest;
    }
    if ancestry(table, me)
        .iter()
        .skip(1)
        .any(|process| process.pid == target)
    {
        return KillVerdict::Refused(Refusal::Ancestor);
    }
    if find(table, target).is_none() {
        return KillVerdict::Allowed;
    }
    let started_by_test =
        |process: &&Process| is_runner(&process.image, &process.argv) || recorded(spawned, process);
    let target_chain = ancestry(table, target);
    if target_chain.iter().any(started_by_test) || orphan_of_recorded(table, &target_chain, spawned)
    {
        KillVerdict::Allowed
    } else {
        KillVerdict::Refused(Refusal::Outside)
    }
}

/// The first process of `victims` (a tree, root first) that `me` may not end, with the reason; `None` lets the whole
/// tree be ended. Not under test, nothing is refused.
#[must_use]
pub fn judge_tree(
    table: &[Process],
    me: u32,
    victims: &[u32],
    spawned: &[Spawned],
) -> Option<(u32, Refusal)> {
    victims
        .iter()
        .find_map(|&victim| match judge_kill(table, me, victim, spawned) {
            KillVerdict::Refused(refusal) => Some((victim, refusal)),
            KillVerdict::NotUnderTest | KillVerdict::Allowed => None,
        })
}

/// The prefix of a Zellij session a test may close.
pub const TEST_SESSION_PREFIX: &str = "hw-test-";

/// What a Zellij command would change, when it is one the guard watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZellijTarget {
    /// A command on one named session.
    Session(String),
    /// A command on every session, or on a session the command does not name.
    Unnamed,
}

const ZELLIJ_SESSION_VERBS: [&str; 3] = ["kill-session", "delete-session", "attach"];

const ZELLIJ_ALL_VERBS: [&str; 2] = ["kill-all-sessions", "delete-all-sessions"];

const ZELLIJ_SESSION_COMMANDS: [&str; 2] = ["run", "quit"];

const ZELLIJ_READ_ACTIONS: [&str; 3] = ["list-", "dump-", "query-"];

/// The session a Zellij command that changes a session acts on, or `None` for a command the guard lets through.
///
/// Watched: `kill-session`, `delete-session`, `kill-all-sessions`, `delete-all-sessions`, `attach`, `quit`, `run`, and
/// every `action` but the reading ones (`list-*`, `dump-*`, `query-*`): closing a tab or a pane, and also typing into
/// one (`write-chars`, `send-keys`), which is how the exit ladder ends a session.
#[must_use]
pub fn zellij_target(args: &[&str]) -> Option<ZellijTarget> {
    let mut session: Option<&str> = None;
    let mut rest = args.iter().copied();
    let verb = loop {
        let arg = rest.next()?;
        if matches!(arg, "-s" | "--session") {
            session = rest.next();
        } else if !arg.starts_with('-') {
            break arg;
        }
    };
    let named = |name: Option<&str>| {
        name.map_or(ZellijTarget::Unnamed, |name| {
            ZellijTarget::Session(name.to_owned())
        })
    };
    if ZELLIJ_ALL_VERBS.contains(&verb) {
        Some(ZellijTarget::Unnamed)
    } else if ZELLIJ_SESSION_VERBS.contains(&verb) {
        Some(named(rest.find(|arg| !arg.starts_with('-'))))
    } else if verb == "action" {
        let action = rest.find(|arg| !arg.starts_with('-'))?;
        (!ZELLIJ_READ_ACTIONS
            .iter()
            .any(|read| action.starts_with(read)))
        .then(|| named(session))
    } else if ZELLIJ_SESSION_COMMANDS.contains(&verb) {
        Some(named(session))
    } else {
        None
    }
}

/// Whether a Zellij command stays inside `session`: it names that session and no other, or only lists the sessions.
///
/// Reading counts too: a command that reads another session's panes, one that names no session and one on every session
/// do not stay inside. A host kept to one session runs nothing else.
#[must_use]
pub fn zellij_stays_in(args: &[&str], session: &str) -> bool {
    let mut named: Option<&str> = None;
    let mut rest = args.iter().copied();
    let verb = loop {
        let Some(arg) = rest.next() else {
            return named.is_none_or(|name| name == session);
        };
        if matches!(arg, "-s" | "--session") {
            named = rest.next();
        } else if !arg.starts_with('-') {
            break arg;
        }
    };
    if named.is_some_and(|name| name != session) || ZELLIJ_ALL_VERBS.contains(&verb) {
        return false;
    }
    if ZELLIJ_SESSION_VERBS.contains(&verb) {
        return rest.find(|arg| !arg.starts_with('-')) == Some(session);
    }
    verb == "list-sessions" || named.is_some()
}

/// Whether a test may run a destructive Zellij command on `target`: only on a session named `hw-test-*`.
#[must_use]
pub fn zellij_allowed(target: &ZellijTarget) -> bool {
    matches!(target, ZellijTarget::Session(name) if name.starts_with(TEST_SESSION_PREFIX))
}

const ZELLIJ_CLOSING_VERBS: [&str; 5] = [
    "kill-session",
    "delete-session",
    "kill-all-sessions",
    "delete-all-sessions",
    "quit",
];

/// Whether a Zellij command ends a session, a tab or a pane.
///
/// `kill-session`, `delete-session`, `kill-all-sessions`, `delete-all-sessions`, `quit`, and `action close-tab*`,
/// `close-pane` or `quit`. Typing into a pane is not one.
#[must_use]
pub fn zellij_closes(args: &[&str]) -> bool {
    let mut rest = args.iter().copied();
    let verb = loop {
        let Some(arg) = rest.next() else {
            return false;
        };
        if matches!(arg, "-s" | "--session") {
            rest.next();
        } else if !arg.starts_with('-') {
            break arg;
        }
    };
    if verb == "action" {
        rest.find(|arg| !arg.starts_with('-'))
            .is_some_and(|action| {
                action.starts_with("close-tab") || matches!(action, "close-pane" | "quit")
            })
    } else {
        ZELLIJ_CLOSING_VERBS.contains(&verb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: Option<u32>, image: &str, started: u64, argv: &[&str]) -> Process {
        Process {
            pid,
            parent,
            image: image.to_owned(),
            started,
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    /// A machine: a Zellij server with a live worker tree, and a terminal running `cargo test` whose test binary
    /// started a sleeper.
    fn machine() -> Vec<Process> {
        vec![
            proc(1, None, "explorer.exe", 100, &[]),
            proc(10, Some(1), "zellij.exe", 200, &["zellij"]),
            proc(11, Some(10), "headwork.exe", 300, &["headwork", "launch"]),
            proc(12, Some(11), "claude.exe", 310, &["claude"]),
            proc(20, Some(1), "bash.exe", 400, &["bash"]),
            proc(
                21,
                Some(20),
                "headwork.exe",
                410,
                &["headwork", "gate", "run"],
            ),
            proc(
                22,
                Some(21),
                "cargo.exe",
                420,
                &["cargo", "+stable", "test", "-p", "headwork"],
            ),
            proc(
                23,
                Some(22),
                "park_resume-ab12.exe",
                500,
                &["park_resume-ab12.exe"],
            ),
            proc(24, Some(23), "headwork.exe", 510, &["headwork", "park"]),
            proc(25, Some(23), "sleep.exe", 505, &["sleep", "600"]),
            proc(26, Some(25), "sleep.exe", 506, &["sleep", "600"]),
            proc(30, Some(999), "fake-claude.exe", 520, &["fake-claude"]),
            proc(
                31,
                Some(1),
                "cargo.exe",
                450,
                &["cargo", "run", "-p", "headwork"],
            ),
            proc(32, Some(31), "headwork.exe", 460, &["headwork", "close"]),
        ]
    }

    #[test]
    fn runners_are_cargo_test_cargo_nextest_and_the_nextest_binary() {
        let cases: [(&str, &[&str], bool); 9] = [
            ("cargo.exe", &["cargo", "test"], true),
            ("cargo", &["cargo", "+nightly", "--locked", "test"], true),
            ("cargo.exe", &["cargo", "t"], true),
            ("cargo.exe", &["cargo", "nextest", "run"], true),
            (
                "cargo-nextest.exe",
                &["cargo-nextest", "nextest", "run"],
                true,
            ),
            ("C:/x/cargo-nextest", &[], true),
            ("cargo.exe", &["cargo", "run", "-p", "headwork"], false),
            ("cargo.exe", &[], false),
            ("headwork.exe", &["headwork", "test"], false),
        ];
        for (image, argv, expected) in cases {
            let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
            assert_eq!(is_runner(image, &argv), expected, "{image} {argv:?}");
        }
    }

    #[test]
    fn under_test_is_found_through_the_ancestors() {
        let table = machine();
        let cases: [(u32, Option<u32>); 5] = [
            (24, Some(22)),
            (23, Some(22)),
            (12, None),
            (32, None),
            (22, None),
        ];
        for (me, expected) in cases {
            assert_eq!(
                runner(&table, me).map(|process| process.pid),
                expected,
                "process {me}"
            );
        }
    }

    #[test]
    fn a_reused_parent_pid_does_not_make_a_runner_an_ancestor() {
        let mut table = machine();
        table.push(proc(
            40,
            Some(22),
            "headwork.exe",
            300,
            &["headwork", "tick"],
        ));
        assert_eq!(
            runner(&table, 40),
            None,
            "cargo 22 started after process 40, so 22 is not its parent"
        );
        assert_eq!(
            ancestry(&table, 40).len(),
            1,
            "the walk stops at the reused pid"
        );
    }

    #[test]
    fn only_a_recorded_process_and_what_it_started_descend_from_the_record() {
        let table = machine();
        let launcher = Spawned {
            pid: 11,
            started: 300,
        };
        let ended = Spawned {
            pid: 999,
            started: 515,
        };
        let reused = Spawned {
            pid: 11,
            started: 250,
        };
        let cases = [
            (11, launcher, true, "the recorded process"),
            (12, launcher, true, "its child"),
            (10, launcher, false, "its parent, the terminal"),
            (23, launcher, false, "an unrelated process"),
            (30, ended, true, "a child whose recorded parent ended"),
            (30, launcher, false, "a child of an unrecorded parent"),
            (11, reused, false, "another program under a recorded pid"),
            (4242, launcher, false, "a process that does not run"),
        ];
        for (target, root, expected, what) in cases {
            assert_eq!(descends_from(&table, target, &[root]), expected, "{what}");
        }
        assert!(
            !descends_from(&table, 11, &[]),
            "with nothing recorded nothing descends"
        );
    }

    #[test]
    fn a_zellij_command_stays_in_a_session_only_when_it_names_it() {
        let own = "hw-eval-demo";
        let cases: [(&[&str], bool); 17] = [
            (&["list-sessions", "-n"], true),
            (&["--version"], true),
            (&["-s", own, "action", "write-chars", "x"], true),
            (&["-s", own, "run", "--", "bash"], true),
            (&["--session", own, "pipe", "--name", "x"], true),
            (&["attach", "-b", own], true),
            (&["attach", "-c", own, "options"], true),
            (&["kill-session", own], true),
            (&["-s", "headwork-all", "action", "write-chars", "x"], false),
            (&["-s", "headwork-all", "action", "dump-screen"], false),
            (&["-s", "headwork-all", "list-sessions"], false),
            (&["action", "close-pane"], false),
            (&["run", "--", "bash"], false),
            (&["attach", "headwork-all"], false),
            (&["-s", own, "kill-session", "headwork-all"], false),
            (&["kill-all-sessions"], false),
            (&["-s", own, "delete-all-sessions"], false),
        ];
        for (args, expected) in cases {
            assert_eq!(zellij_stays_in(args, own), expected, "{args:?}");
        }
    }

    #[test]
    fn a_parent_loop_ends_the_walk() {
        let table = vec![
            proc(1, Some(2), "a", 10, &[]),
            proc(2, Some(1), "b", 10, &[]),
        ];
        assert_eq!(ancestry(&table, 1).len(), 2, "each process is visited once");
    }

    #[test]
    fn the_kill_guard_allows_descendants_and_refuses_the_rest() {
        let table = machine();
        let spawned = [Spawned {
            pid: 30,
            started: 520,
        }];
        let cases: [(u32, u32, KillVerdict); 13] = [
            (24, 25, KillVerdict::Allowed),
            (24, 26, KillVerdict::Allowed),
            (24, 24, KillVerdict::Allowed),
            (24, 30, KillVerdict::Allowed),
            (24, 4_000_000_000, KillVerdict::Allowed),
            (24, 11, KillVerdict::Refused(Refusal::Outside)),
            (24, 12, KillVerdict::Refused(Refusal::Outside)),
            (24, 10, KillVerdict::Refused(Refusal::Outside)),
            (24, 23, KillVerdict::Refused(Refusal::Ancestor)),
            (24, 22, KillVerdict::Refused(Refusal::Ancestor)),
            (24, 20, KillVerdict::Refused(Refusal::Ancestor)),
            (32, 12, KillVerdict::NotUnderTest),
            (12, 11, KillVerdict::NotUnderTest),
        ];
        for (me, target, expected) in cases {
            assert_eq!(
                judge_kill(&table, me, target, &spawned),
                expected,
                "{me} ending {target}"
            );
        }
    }

    #[test]
    fn an_orphan_counts_only_when_recorded_with_its_start_time() {
        let table = machine();
        let stale = [Spawned {
            pid: 30,
            started: 100,
        }];
        assert_eq!(
            judge_kill(&table, 24, 30, &stale),
            KillVerdict::Refused(Refusal::Outside),
            "a recorded pid that now names another program does not count"
        );
        assert_eq!(
            judge_kill(&table, 24, 30, &[]),
            KillVerdict::Refused(Refusal::Outside),
            "an orphan nobody recorded is refused"
        );
    }

    #[test]
    fn a_descendant_of_a_detached_start_runs_under_test_even_as_an_orphan() {
        let mut table = machine();
        table.push(proc(
            33,
            Some(30),
            "headwork.exe",
            530,
            &["headwork", "launch"],
        ));
        let spawned = [Spawned {
            pid: 30,
            started: 520,
        }];
        assert!(
            !under_test(&table, 33, &[]),
            "without the record its runner is out of sight"
        );
        assert!(
            under_test(&table, 33, &spawned),
            "the record of the detached start says so"
        );
        assert_eq!(
            judge_kill(&table, 33, 12, &spawned),
            KillVerdict::Refused(Refusal::Outside),
            "an orphan of a test may not end a live worker"
        );
        assert_eq!(
            judge_kill(&table, 33, 30, &spawned),
            KillVerdict::Refused(Refusal::Ancestor),
            "nor its own parent"
        );
        assert_eq!(
            judge_kill(&table, 33, 25, &spawned),
            KillVerdict::Allowed,
            "a sleeper of the test run may go"
        );
    }

    #[test]
    fn an_orphan_whose_missing_parent_was_recorded_is_under_test() {
        let mut table = machine();
        table.push(proc(
            50,
            Some(777),
            "headwork.exe",
            600,
            &["headwork", "launch"],
        ));
        table.push(proc(
            51,
            Some(50),
            "headwork.exe",
            610,
            &["headwork", "close"],
        ));
        let spawned = [Spawned {
            pid: 777,
            started: 590,
        }];
        assert!(!under_test(&table, 51, &[]), "no record, no link");
        assert!(
            under_test(&table, 51, &spawned),
            "the grandchild of a gone recorded program"
        );
        assert!(under_test(&table, 50, &spawned), "the orphan itself");
    }

    #[test]
    fn a_record_that_started_after_the_orphan_does_not_count() {
        let mut table = machine();
        table.push(proc(
            50,
            Some(777),
            "headwork.exe",
            600,
            &["headwork", "launch"],
        ));
        let later = [Spawned {
            pid: 777,
            started: 600 + START_SLACK_S + 1,
        }];
        assert!(!under_test(&table, 50, &later));
        assert_eq!(
            judge_kill(&table, 50, 12, &later),
            KillVerdict::NotUnderTest
        );
    }

    #[test]
    fn a_chain_reaching_a_live_root_stays_not_under_test() {
        let table = machine();
        let recorded_root = [Spawned {
            pid: 999,
            started: 100,
        }];
        assert!(
            !under_test(&table, 32, &recorded_root),
            "cargo run reaches a live root: the chain does not stop at a missing parent, whatever else is recorded"
        );
        let mut with_gone = table.clone();
        with_gone.push(proc(60, Some(999), "x.exe", 700, &[]));
        assert!(
            !under_test(&with_gone, 60, &[]),
            "a missing parent nobody recorded"
        );
        assert!(!under_test(&table, 32, &[]));
    }

    #[test]
    fn a_record_far_older_than_the_orphan_is_a_reused_pid() {
        let mut table = machine();
        table.push(proc(
            50,
            Some(777),
            "headwork.exe",
            100_000,
            &["headwork", "launch"],
        ));
        let stale = [Spawned {
            pid: 777,
            started: 100_000 - ORPHAN_RECORD_WINDOW_S - 1,
        }];
        let fresh = [Spawned {
            pid: 777,
            started: 100_000 - ORPHAN_RECORD_WINDOW_S,
        }];
        assert!(
            !under_test(&table, 50, &stale),
            "recorded in an earlier run"
        );
        assert_eq!(
            judge_kill(&table, 24, 50, &stale),
            KillVerdict::Refused(Refusal::Outside)
        );
        assert!(under_test(&table, 50, &fresh), "inside the window");
    }

    #[test]
    fn kills_of_an_orphaned_target_follow_the_same_rule() {
        let mut table = machine();
        table.push(proc(70, Some(888), "sleep.exe", 620, &["sleep"]));
        let spawned = [Spawned {
            pid: 888,
            started: 610,
        }];
        assert_eq!(judge_kill(&table, 24, 70, &spawned), KillVerdict::Allowed);
        assert_eq!(
            judge_kill(&table, 24, 70, &[]),
            KillVerdict::Refused(Refusal::Outside)
        );
        let later = [Spawned {
            pid: 888,
            started: 9999,
        }];
        assert_eq!(
            judge_kill(&table, 24, 70, &later),
            KillVerdict::Refused(Refusal::Outside)
        );
    }

    #[test]
    fn zellij_verbs_name_their_session() {
        let session = |name: &str| Some(ZellijTarget::Session(name.to_owned()));
        let cases: [(&[&str], Option<ZellijTarget>); 20] = [
            (&["kill-session", "headwork"], session("headwork")),
            (
                &["delete-session", "--force", "headwork"],
                session("headwork"),
            ),
            (&["kill-all-sessions", "-y"], Some(ZellijTarget::Unnamed)),
            (&["delete-all-sessions"], Some(ZellijTarget::Unnamed)),
            (&["attach", "-b", "hw-test-x"], session("hw-test-x")),
            (
                &["-s", "headwork", "action", "close-tab-by-id", "3"],
                session("headwork"),
            ),
            (
                &["-s", "headwork", "action", "close-tab"],
                session("headwork"),
            ),
            (
                &[
                    "-s",
                    "me-sim",
                    "action",
                    "close-pane",
                    "--pane-id",
                    "terminal_2",
                ],
                session("me-sim"),
            ),
            (&["action", "close-pane"], Some(ZellijTarget::Unnamed)),
            (&["-s", "headwork", "action", "quit"], session("headwork")),
            (&["-s", "headwork", "action", "list-panes", "--json"], None),
            (
                &["-s", "headwork", "action", "rename-tab-by-id", "3", "x"],
                session("headwork"),
            ),
            (
                &["-s", "headwork", "action", "write-chars", "/exit"],
                session("headwork"),
            ),
            (
                &["--session", "headwork", "action", "send-keys", "Enter"],
                session("headwork"),
            ),
            (
                &[
                    "-s",
                    "hw",
                    "run",
                    "--in-place",
                    "--close-replaced-pane",
                    "--",
                    "x",
                ],
                session("hw"),
            ),
            (&["-s", "hw-test-t", "action", "list-clients"], None),
            (&["-s", "headwork", "action", "dump-screen"], None),
            (&["--version"], None),
            (&["list-sessions", "-n"], None),
            (&[], None),
        ];
        for (args, expected) in cases {
            assert_eq!(zellij_target(args), expected, "{args:?}");
        }
    }

    #[test]
    fn the_closing_verbs_are_told_from_typing() {
        let zellij: [(&[&str], bool); 10] = [
            (&["kill-session", "x"], true),
            (&["delete-all-sessions"], true),
            (&["-s", "x", "action", "close-tab-by-id", "3"], true),
            (&["-s", "x", "action", "close-pane"], true),
            (&["-s", "x", "action", "quit"], true),
            (&["quit"], true),
            (&["-s", "x", "action", "write-chars", "q"], false),
            (&["-s", "x", "action", "send-keys", "Enter"], false),
            (&["list-sessions"], false),
            (&[], false),
        ];
        for (args, expected) in zellij {
            assert_eq!(zellij_closes(args), expected, "zellij {args:?}");
        }
    }

    #[test]
    fn only_hw_test_sessions_may_be_closed() {
        let cases = [
            (ZellijTarget::Session("hw-test-touch-12".to_owned()), true),
            (ZellijTarget::Session("headwork".to_owned()), false),
            (ZellijTarget::Session("headwork-control".to_owned()), false),
            (ZellijTarget::Session("hw-touch-test-12".to_owned()), false),
            (ZellijTarget::Unnamed, false),
        ];
        for (target, expected) in cases {
            assert_eq!(zellij_allowed(&target), expected, "{target:?}");
        }
    }

    #[test]
    fn a_tree_is_refused_at_its_first_foreign_process() {
        let mut table = machine();
        table.push(proc(27, Some(26), "sleep.exe", 507, &["sleep"]));
        assert_eq!(
            judge_tree(&table, 24, &[23], &[]),
            Some((23, Refusal::Ancestor))
        );
        assert_eq!(
            judge_tree(&table, 24, &[25, 26, 27], &[]),
            None,
            "a tree under the runner is allowed"
        );
        assert_eq!(
            judge_tree(&table, 24, &[25, 26, 27, 12], &[]),
            Some((12, Refusal::Outside)),
            "a foreign process deep in the tree refuses the whole tree"
        );
        assert_eq!(
            judge_tree(&table, 12, &[11, 12], &[]),
            None,
            "not under test, nothing is refused"
        );
    }
}
