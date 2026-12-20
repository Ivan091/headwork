//! What ending the tree of one process ends, and what it leaves alone.
//!
//! The tree is read from the recorded parent links of a process table. Windows keeps a child's recorded parent pid
//! after the parent ends, and pids are reused, so a link counts only when the parent started no later than the child
//! ([`started_in_order`]): otherwise a program that took a dead parent's pid would adopt its orphans, as a kill once
//! adopted every Zellij server, whose `zellij attach -b` parent exits at once (#909). A start time that could not be
//! read (0) links nothing.
//!
//! A Zellij server is never ended by a process kill: it is the whole session with every pane. Zellij's own
//! `kill-session` ends one.

use crate::process::started_in_order;
use crate::reap::stem;
use crate::test_guard::Process;

fn linked(parent: &Process, child: &Process) -> bool {
    child.parent == Some(parent.pid)
        && child.pid != parent.pid
        && parent.started != 0
        && child.started != 0
        && started_in_order(parent.started, child.started)
}

/// The process `root` followed by its descendants, breadth first, so each process comes after the one it descends
/// from; empty when `root` does not run.
#[must_use]
pub fn descendants(table: &[Process], root: u32) -> Vec<&Process> {
    descend(table, root, |_| true)
}

fn descend(table: &[Process], root: u32, enter: impl Fn(&Process) -> bool) -> Vec<&Process> {
    let mut found: Vec<&Process> = table
        .iter()
        .filter(|process| process.pid == root)
        .take(1)
        .collect();
    let mut next = 0;
    while let Some(parent) = found.get(next).copied() {
        next += 1;
        if !enter(parent) {
            continue;
        }
        for child in table {
            if linked(parent, child) && !found.iter().any(|seen| seen.pid == child.pid) {
                found.push(child);
            }
        }
    }
    found
}

/// Whether a process may be a Zellij server: a `zellij` image whose command line holds `--server`, or whose command
/// line could not be read (empty), since a server must never be taken for something else.
#[must_use]
pub fn may_be_zellij_server(process: &Process) -> bool {
    stem(&process.image) == "zellij"
        && (process.argv.is_empty() || process.argv.iter().skip(1).any(|arg| arg == "--server"))
}

/// What ending the tree of one process ends, and what it leaves alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePlan<'a> {
    /// The processes to end, breadth first from the root: end them in reverse, deepest first.
    pub victims: Vec<&'a Process>,
    /// The Zellij servers in the tree (the root itself included), left running with everything under them.
    pub spared: Vec<&'a Process>,
}

/// The tree of `root` as [`descendants`] finds it, with every process [`may_be_zellij_server`] names, and its own
/// subtree, left out and named in [`TreePlan::spared`].
#[must_use]
pub fn tree_plan(table: &[Process], root: u32) -> TreePlan<'_> {
    let (spared, victims) = descend(table, root, |process| !may_be_zellij_server(process))
        .into_iter()
        .partition(|process| may_be_zellij_server(process));
    TreePlan { victims, spared }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::START_SLACK_S;

    fn proc(pid: u32, parent: Option<u32>, image: &str, started: u64, argv: &[&str]) -> Process {
        Process {
            pid,
            parent,
            image: image.to_owned(),
            started,
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    fn pids(processes: &[&Process]) -> Vec<u32> {
        processes.iter().map(|process| process.pid).collect()
    }

    /// A terminal running a tree, and a Zellij server whose `attach -b` parent 50 ended; pid 50 now names a later
    /// program.
    fn machine() -> Vec<Process> {
        vec![
            proc(1, None, "explorer.exe", 100, &[]),
            proc(20, Some(1), "bash.exe", 400, &["bash"]),
            proc(21, Some(20), "cargo.exe", 410, &["cargo"]),
            proc(22, Some(21), "test.exe", 420, &["test"]),
            proc(23, Some(21), "sleep.exe", 430, &["sleep"]),
            proc(
                60,
                Some(50),
                "zellij.exe",
                101,
                &["zellij", "--server", "C:/s/headwork-control"],
            ),
            proc(61, Some(60), "bash.exe", 102, &["bash"]),
            proc(50, Some(1), "conhost.exe", 900, &["conhost"]),
            proc(51, Some(50), "git.exe", 901, &["git"]),
        ]
    }

    #[test]
    fn descendants_follow_live_links_breadth_first() {
        let table = machine();
        let cases: [(u32, &[u32]); 5] = [
            (20, &[20, 21, 22, 23]),
            (21, &[21, 22, 23]),
            (23, &[23]),
            (50, &[50, 51]),
            (4_000_000_000, &[]),
        ];
        for (root, expected) in cases {
            assert_eq!(
                pids(&descendants(&table, root)),
                expected,
                "the tree of {root}"
            );
        }
    }

    #[test]
    fn a_stale_parent_link_does_not_adopt_an_older_process() {
        let mut table = machine();
        table.push(proc(
            52,
            Some(50),
            "same-second.exe",
            900 - START_SLACK_S,
            &[],
        ));
        table.push(proc(
            53,
            Some(50),
            "too-early.exe",
            900 - START_SLACK_S - 1,
            &[],
        ));
        assert_eq!(
            pids(&descendants(&table, 50)),
            [50, 51, 52],
            "server 60 and process 53 started before 50 took the pid, so they are not its children; 52 is within the slack"
        );
    }

    #[test]
    fn an_unread_start_time_links_nothing() {
        let table = vec![
            proc(1, None, "a.exe", 0, &[]),
            proc(2, Some(1), "b.exe", 5, &[]),
            proc(3, None, "c.exe", 5, &[]),
            proc(4, Some(3), "d.exe", 0, &[]),
        ];
        assert_eq!(pids(&descendants(&table, 1)), [1]);
        assert_eq!(pids(&descendants(&table, 3)), [3]);
    }

    #[test]
    fn the_tree_plan_spares_a_zellij_server_and_its_panes() {
        let mut table = machine();
        table.push(proc(
            70,
            Some(20),
            "zellij.exe",
            600,
            &["zellij", "attach", "-b", "hw-test-x"],
        ));
        table.push(proc(
            71,
            Some(70),
            "zellij.exe",
            601,
            &["zellij", "--server", "C:/s/hw-test-x"],
        ));
        table.push(proc(72, Some(71), "bash.exe", 602, &["bash"]));
        table.push(proc(73, Some(70), "zellij.exe", 601, &["zellij", "web"]));
        let plan = tree_plan(&table, 70);
        assert_eq!(
            pids(&plan.victims),
            [70, 73],
            "the client and a non-server zellij are ended"
        );
        assert_eq!(
            pids(&plan.spared),
            [71],
            "the server is spared, and its pane 72 with it"
        );
        let root = tree_plan(&table, 71);
        assert!(
            root.victims.is_empty(),
            "a server named as the root is not ended"
        );
        assert_eq!(pids(&root.spared), [71]);
    }

    #[test]
    fn a_zellij_whose_command_line_was_not_read_counts_as_a_server() {
        let cases: [(&str, &[&str], bool); 5] = [
            ("zellij.exe", &["zellij", "--server", "s"], true),
            ("/usr/bin/zellij", &[], true),
            ("zellij.exe", &["zellij", "attach", "s"], false),
            ("bash.exe", &[], false),
            ("bash.exe", &["bash", "--server"], false),
        ];
        for (image, argv, expected) in cases {
            assert_eq!(
                may_be_zellij_server(&proc(1, None, image, 1, argv)),
                expected,
                "{image} {argv:?}"
            );
        }
    }

    mod random {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn the_tree_is_every_linked_descendant_and_none_started_before_its_parent(
                rows in proptest::collection::vec((0u32..30, proptest::option::of(0u32..30), 0u64..20), 0..40),
                root in 0u32..30,
            ) {
                let mut table: Vec<Process> = Vec::new();
                for (pid, parent, started) in rows {
                    if table.iter().all(|process| process.pid != pid) {
                        table.push(proc(pid, parent, "p.exe", started, &[]));
                    }
                }
                let tree = descendants(&table, root);
                for (at, child) in tree.iter().enumerate().skip(1) {
                    let parent = tree.iter().take(at).find(|process| Some(process.pid) == child.parent);
                    prop_assert!(parent.is_some(), "{} follows its parent", child.pid);
                    prop_assert!(
                        parent.is_some_and(|parent| started_in_order(parent.started, child.started)),
                        "{} started before its parent", child.pid
                    );
                }
                for process in &table {
                    let parent_in_tree = tree.iter().any(|parent| linked(parent, process));
                    prop_assert_eq!(
                        tree.iter().any(|seen| seen.pid == process.pid),
                        process.pid == root || parent_in_tree,
                        "{} is in the tree exactly when linked to it", process.pid
                    );
                }
                let mut seen: Vec<u32> = pids(&tree);
                seen.sort_unstable();
                seen.dedup();
                prop_assert_eq!(seen.len(), tree.len(), "each process once, cycles included");
            }
        }
    }
}
