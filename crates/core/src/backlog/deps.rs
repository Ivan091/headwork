//! Dependencies between backlog items and the shape of epics (`docs/backlog.md`, section 11).
//!
//! Pure: the store gathers the facts (the edges, the statuses, the kinds), asks these guards and writes the rows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::UnknownWord;
use crate::backlog::{AWAITING_INSTALL, BacklogStatus, BlockReason, ItemStatus, ReturnTo, Target};
use crate::vocabulary::text_enum;

text_enum!(
    /// What an item is: work to do, or an epic that groups items.
    ItemKind, "item kind" {
        /// Work a task can do.
        Item => "item",
        /// A group of items, one level deep.
        Epic => "epic",
    }
);

text_enum!(
    /// What a dependency edge waits for.
    DepNeeds, "dependency need" {
        /// The dependency is done: its pull request merged.
        Merged => "merged",
        /// The dependency is done and its merge commit is in the installed headwork.
        Installed => "installed",
    }
);

/// What the dependency guards know about one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepNode {
    /// The item id.
    pub id: i64,
    /// Where it stands.
    pub status: ItemStatus,
    /// Where it returns to when unblocked, for a blocked item.
    pub returns_to: Option<ReturnTo>,
}

/// What the epic guard knows about the parent a new item names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentFacts {
    /// The parent id.
    pub id: i64,
    /// Whether it is an item or an epic.
    pub kind: ItemKind,
    /// The parent's own parent, if it has one.
    pub parent: Option<i64>,
}

/// Why a dependency or an epic's shape was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DepRefusal {
    /// An item that depends on itself.
    #[error("an item cannot depend on itself")]
    SelfDependency,
    /// A dependency that would close a loop; the path runs from the item back to itself.
    #[error(
        "the dependency would close a cycle: {}; do not add it, or first remove an edge on that path",
        join(.0)
    )]
    Cycle(Vec<i64>),
    /// The item is not in the backlog or blocked, so a dependency cannot gate it.
    #[error("#{id} is {status}: a dependency is added only to an item in the backlog or blocked")]
    ItemStarted {
        /// The item.
        id: i64,
        /// Its status.
        status: ItemStatus,
    },
    /// An item blocked out of progress, which takes no dependency.
    #[error(
        "#{0} is blocked from in progress: an item in progress takes no dependency; move it to the backlog first (Later)"
    )]
    BlockedInProgress(i64),
    /// A dependency that was cancelled and will never be done.
    #[error(
        "#{0} is cancelled and will never be done: leave it out, or name the open item that replaces it (`backlog_list`)"
    )]
    DependencyCancelled(i64),
    /// A parent that is not an epic.
    #[error("#{0} is not an epic: only an epic has children")]
    ParentNotEpic(i64),
    /// A parent that has a parent of its own.
    #[error("#{0} has a parent itself: epics are one level deep")]
    ParentHasParent(i64),
    /// An epic given a parent.
    #[error("an epic has no parent: epics are one level deep")]
    EpicWithParent,
}

fn join(path: &[i64]) -> String {
    path.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(" -> ")
}

/// The cycle that adding "`item` depends on `dep`" would close, or `None`.
///
/// `edges` are `(item, depends_on)` pairs. The path starts at `item`, runs through `dep` along existing dependencies and
/// ends at `item` again, so its first and last ids are the same.
#[must_use]
pub fn would_cycle(edges: &[(i64, i64)], item: i64, dep: i64) -> Option<Vec<i64>> {
    if item == dep {
        return Some(vec![item, item]);
    }
    let mut next: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for &(from, to) in edges {
        next.entry(from).or_default().push(to);
    }
    let mut seen = BTreeSet::from([dep]);
    let mut stack = vec![vec![dep]];
    while let Some(path) = stack.pop() {
        let Some(&last) = path.last() else {
            continue;
        };
        for &to in next.get(&last).into_iter().flatten() {
            if to == item {
                let mut cycle = vec![item];
                cycle.extend(path);
                cycle.push(item);
                return Some(cycle);
            }
            if seen.insert(to) {
                let mut longer = path.clone();
                longer.push(to);
                stack.push(longer);
            }
        }
    }
    None
}

/// The guard for adding "`item` depends on `dep`".
///
/// Refused, in this order: itself, an item not in the backlog or blocked, a blocked item that does not return to the
/// backlog, a cancelled dependency, a cycle. A dependency already done is allowed (it gates nothing).
///
/// # Errors
///
/// Returns the [`DepRefusal`] that names why.
pub fn check_dependency(
    edges: &[(i64, i64)],
    item: DepNode,
    dep: DepNode,
) -> Result<(), DepRefusal> {
    if item.id == dep.id {
        return Err(DepRefusal::SelfDependency);
    }
    if !matches!(item.status, ItemStatus::Backlog | ItemStatus::Blocked) {
        return Err(DepRefusal::ItemStarted {
            id: item.id,
            status: item.status,
        });
    }
    if item.status == ItemStatus::Blocked && item.returns_to != Some(ReturnTo::Backlog) {
        return Err(DepRefusal::BlockedInProgress(item.id));
    }
    if dep.status == ItemStatus::Cancelled {
        return Err(DepRefusal::DependencyCancelled(dep.id));
    }
    if let Some(cycle) = would_cycle(edges, item.id, dep.id) {
        return Err(DepRefusal::Cycle(cycle));
    }
    Ok(())
}

/// The dependencies of an item that still hold it back, split the one way every part of the backlog reads them: a
/// cancelled dependency first, then a paused one, then one that is not done.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WaitingDependencies {
    /// The dependencies neither done, cancelled nor paused, in the order given.
    pub open: Vec<i64>,
    /// The cancelled dependencies, in the order given.
    pub cancelled: Vec<i64>,
    /// The dependencies blocked as `paused`, in the order given ([`WaitingDependencies::with_paused`]).
    pub paused: Vec<i64>,
    /// The dependencies done but not yet in the installed headwork, on an edge that needs it
    /// ([`WaitingDependencies::with_uninstalled`]).
    pub uninstalled: Vec<i64>,
}

impl WaitingDependencies {
    /// Splits `(dependency, status)` pairs; done dependencies gate nothing and are dropped.
    #[must_use]
    pub fn of(dependencies: &[(i64, ItemStatus)]) -> Self {
        let mut waiting = Self::default();
        for &(id, status) in dependencies {
            match status {
                ItemStatus::Done => {}
                ItemStatus::Cancelled => waiting.cancelled.push(id),
                ItemStatus::Backlog | ItemStatus::InProgress | ItemStatus::Blocked => {
                    waiting.open.push(id);
                }
            }
        }
        waiting
    }

    /// Moves the open dependencies among `paused` (those blocked as `paused`) to [`WaitingDependencies::paused`].
    #[must_use]
    pub fn with_paused(mut self, paused: &[i64]) -> Self {
        let (now_paused, open) = self.open.into_iter().partition(|id| paused.contains(id));
        self.open = open;
        self.paused = now_paused;
        self
    }

    /// Adds the done dependencies whose edge needs the install and has not got it.
    #[must_use]
    pub fn with_uninstalled(mut self, uninstalled: &[i64]) -> Self {
        self.uninstalled = uninstalled.to_vec();
        self
    }

    /// Whether any dependency holds the item back.
    #[must_use]
    pub const fn any(&self) -> bool {
        !self.open.is_empty()
            || !self.cancelled.is_empty()
            || !self.paused.is_empty()
            || !self.uninstalled.is_empty()
    }

    /// How many dependencies still hold the item and are not cancelled: the open, paused and uninstalled ones.
    #[must_use]
    pub const fn not_done(&self) -> usize {
        self.open.len() + self.paused.len() + self.uninstalled.len()
    }

    /// The ids with what holds them back, as `#4 (open), #5 (paused), #3 (cancelled)`.
    #[must_use]
    pub fn describe(&self) -> String {
        self.open
            .iter()
            .map(|id| format!("#{id} (open)"))
            .chain(self.paused.iter().map(|id| format!("#{id} (paused)")))
            .chain(
                self.uninstalled
                    .iter()
                    .map(|id| format!("#{id} ({AWAITING_INSTALL})")),
            )
            .chain(self.cancelled.iter().map(|id| format!("#{id} (cancelled)")))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The move that makes the block of an item match its dependencies, or `None` when it already does.
///
/// Only an item in the backlog, or blocked for `depends`, `dep_cancelled` or `dep_paused`, is touched; every other status,
/// a `paused` block among them, is left alone. A cancelled dependency beats a paused one, which beats an open one: it
/// blocks `dep_cancelled` with the note `#<dep> cancelled`, else a paused one blocks `dep_paused` with the note
/// `#<dep> paused`, else an open one blocks `depends` with the note `#<dep>`; with none waiting, a dependency block is
/// lifted.
#[must_use]
pub fn dependency_block(status: &BacklogStatus, waiting: &WaitingDependencies) -> Option<Target> {
    let held = match status {
        BacklogStatus::Backlog => None,
        BacklogStatus::Blocked(block) if block.reason.is_dependency() => {
            Some((block.reason, block.note.as_deref()))
        }
        BacklogStatus::Blocked(_)
        | BacklogStatus::InProgress
        | BacklogStatus::Done
        | BacklogStatus::Cancelled => return None,
    };
    let wanted = waiting
        .cancelled
        .first()
        .map(|dep| (BlockReason::DepCancelled, format!("#{dep} cancelled")))
        .or_else(|| {
            waiting
                .paused
                .first()
                .map(|dep| (BlockReason::DepPaused, format!("#{dep} paused")))
        })
        .or_else(|| {
            waiting
                .open
                .first()
                .map(|dep| (BlockReason::Depends, format!("#{dep}")))
        })
        .or_else(|| {
            waiting
                .uninstalled
                .first()
                .map(|dep| (BlockReason::Depends, format!("#{dep} ({AWAITING_INSTALL})")))
        });
    match (wanted, held) {
        (Some((reason, note)), current) if current != Some((reason, Some(note.as_str()))) => {
            Some(Target::Blocked {
                reason,
                note: Some(note),
            })
        }
        (None, Some(_)) => Some(Target::Unblock),
        _ => None,
    }
}

/// The guard for the shape of a new item: a parent must be an epic with no parent, and an epic has none.
///
/// # Errors
///
/// Returns the [`DepRefusal`] that names why.
pub const fn check_parent(kind: ItemKind, parent: Option<ParentFacts>) -> Result<(), DepRefusal> {
    let Some(parent) = parent else {
        return Ok(());
    };
    if matches!(kind, ItemKind::Epic) {
        return Err(DepRefusal::EpicWithParent);
    }
    if !matches!(parent.kind, ItemKind::Epic) {
        return Err(DepRefusal::ParentNotEpic(parent.id));
    }
    if parent.parent.is_some() {
        return Err(DepRefusal::ParentHasParent(parent.id));
    }
    Ok(())
}

/// What the guard of an item becoming an epic knows (`docs/backlog.md`, section 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MakeEpicFacts {
    /// Whether it is an item or an epic already.
    pub kind: ItemKind,
    /// Whether it belongs to an epic.
    pub has_parent: bool,
    /// Where it stands.
    pub status: ItemStatus,
    /// Whether the acting task is its analyzer: the task a move of kind `analyze` linked to it.
    pub actor_is_analyzer: bool,
}

/// Why an item may not become an epic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KindRefusal {
    /// It is an epic already; an epic never becomes an item again.
    #[error("it is an epic already")]
    AlreadyEpic,
    /// It belongs to an epic, which is one level deep.
    #[error("it is a child of an epic: epics are one level deep")]
    Child,
    /// It is not in progress, so no analysis runs on it.
    #[error(
        "it is {0}, not under analysis: only an item in progress with its analyzer becomes an epic"
    )]
    NotUnderAnalysis(ItemStatus),
    /// The acting task is not its analyzer.
    #[error("only its analyzer makes an item an epic")]
    NotItsAnalyzer,
}

/// The guard of an item becoming an epic, once and never back: a plain item with no parent, in progress, made an epic by
/// its own analyzer.
///
/// # Errors
///
/// Returns the [`KindRefusal`] that names why.
pub const fn check_make_epic(facts: &MakeEpicFacts) -> Result<(), KindRefusal> {
    if matches!(facts.kind, ItemKind::Epic) {
        return Err(KindRefusal::AlreadyEpic);
    }
    if facts.has_parent {
        return Err(KindRefusal::Child);
    }
    if !matches!(facts.status, ItemStatus::InProgress) {
        return Err(KindRefusal::NotUnderAnalysis(facts.status));
    }
    if !facts.actor_is_analyzer {
        return Err(KindRefusal::NotItsAnalyzer);
    }
    Ok(())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::backlog::Block;

    const fn node(id: i64, status: ItemStatus) -> DepNode {
        DepNode {
            id,
            status,
            returns_to: Some(ReturnTo::Backlog),
        }
    }

    type Row<'a> = (&'a BacklogStatus, Vec<(i64, ItemStatus)>, Option<Target>);

    fn blocked(reason: BlockReason) -> BacklogStatus {
        BacklogStatus::Blocked(Block {
            reason,
            note: match reason {
                BlockReason::Depends => Some("#1".to_owned()),
                BlockReason::DepCancelled => Some("#1 cancelled".to_owned()),
                BlockReason::DepPaused => Some("#2 paused".to_owned()),
                BlockReason::TaskLost
                | BlockReason::Partial
                | BlockReason::Decision
                | BlockReason::Event
                | BlockReason::Paused => None,
            },
            before: ReturnTo::Backlog,
        })
    }

    fn block_to(reason: BlockReason, note: &str) -> Target {
        Target::Blocked {
            reason,
            note: Some(note.to_owned()),
        }
    }

    #[test]
    fn the_dependency_block_follows_the_dependencies() {
        use ItemStatus as S;
        let depends = blocked(BlockReason::Depends);
        let cancelled = blocked(BlockReason::DepCancelled);
        let backlog = BacklogStatus::Backlog;
        let table: Vec<Row<'_>> = vec![
            (&backlog, vec![], None),
            (&backlog, vec![(1, S::Done)], None),
            (
                &backlog,
                vec![(1, S::Done), (2, S::InProgress)],
                Some(block_to(BlockReason::Depends, "#2")),
            ),
            (
                &backlog,
                vec![(1, S::Blocked)],
                Some(block_to(BlockReason::Depends, "#1")),
            ),
            (
                &backlog,
                vec![(1, S::Backlog), (2, S::Cancelled)],
                Some(block_to(BlockReason::DepCancelled, "#2 cancelled")),
            ),
            (
                &backlog,
                vec![(3, S::Cancelled), (2, S::Cancelled)],
                Some(block_to(BlockReason::DepCancelled, "#3 cancelled")),
            ),
            (&depends, vec![], Some(Target::Unblock)),
            (&depends, vec![(1, S::Done)], Some(Target::Unblock)),
            (&depends, vec![(1, S::Backlog)], None),
            (
                &depends,
                vec![(1, S::Done), (2, S::Backlog)],
                Some(block_to(BlockReason::Depends, "#2")),
            ),
            (
                &depends,
                vec![(1, S::Cancelled)],
                Some(block_to(BlockReason::DepCancelled, "#1 cancelled")),
            ),
            (&cancelled, vec![(1, S::Cancelled), (2, S::Backlog)], None),
            (
                &cancelled,
                vec![(2, S::Backlog)],
                Some(block_to(BlockReason::Depends, "#2")),
            ),
            (&cancelled, vec![(1, S::Done)], Some(Target::Unblock)),
        ];
        for (status, dependencies, want) in table {
            assert_eq!(
                dependency_block(status, &WaitingDependencies::of(&dependencies)),
                want,
                "{status} {dependencies:?}"
            );
        }
    }

    #[test]
    fn an_uninstalled_dependency_holds_the_item_below_an_open_one() {
        let done = [(1, ItemStatus::Done)];
        let waiting = WaitingDependencies::of(&done).with_uninstalled(&[1]);
        assert!(waiting.any());
        assert_eq!(waiting.not_done(), 1);
        assert_eq!(waiting.describe(), "#1 (merged, not installed)");
        let held = block_to(BlockReason::Depends, "#1 (merged, not installed)");
        let table = [
            (BacklogStatus::Backlog, waiting.clone(), Some(held.clone())),
            (blocked(BlockReason::Depends), waiting, Some(held)),
            (
                BacklogStatus::Backlog,
                WaitingDependencies::of(&[(1, ItemStatus::Done), (2, ItemStatus::Backlog)])
                    .with_uninstalled(&[1]),
                Some(block_to(BlockReason::Depends, "#2")),
            ),
            (BacklogStatus::Backlog, WaitingDependencies::of(&done), None),
        ];
        for (status, waiting, want) in table {
            assert_eq!(
                dependency_block(&status, &waiting),
                want,
                "{status} {waiting:?}"
            );
        }
        assert_eq!(
            dependency_block(
                &blocked(BlockReason::Depends),
                &WaitingDependencies::of(&done)
            ),
            Some(Target::Unblock)
        );
    }

    #[test]
    fn the_dependency_block_leaves_other_statuses_alone() {
        let waiting = [(1, ItemStatus::Cancelled), (2, ItemStatus::Backlog)];
        for status in [
            BacklogStatus::InProgress,
            BacklogStatus::Done,
            BacklogStatus::Cancelled,
            blocked(BlockReason::Decision),
            blocked(BlockReason::Event),
            blocked(BlockReason::TaskLost),
            blocked(BlockReason::Partial),
            blocked(BlockReason::Paused),
        ] {
            assert_eq!(
                dependency_block(&status, &WaitingDependencies::of(&waiting)),
                None,
                "{status}"
            );
            assert_eq!(
                dependency_block(&status, &WaitingDependencies::default()),
                None,
                "{status}"
            );
        }
    }

    #[test]
    fn a_paused_dependency_blocks_dep_paused_below_a_cancelled_one_and_above_an_open_one() {
        let waiting = |deps: &[(i64, ItemStatus)], paused: &[i64]| {
            WaitingDependencies::of(deps).with_paused(paused)
        };
        let backlog = BacklogStatus::Backlog;
        let dep_paused = blocked(BlockReason::DepPaused);
        let depends = blocked(BlockReason::Depends);
        let table = [
            (
                &backlog,
                waiting(&[(2, ItemStatus::Blocked)], &[2]),
                Some(block_to(BlockReason::DepPaused, "#2 paused")),
            ),
            (
                &depends,
                waiting(&[(1, ItemStatus::Backlog), (2, ItemStatus::Blocked)], &[2]),
                Some(block_to(BlockReason::DepPaused, "#2 paused")),
            ),
            (
                &dep_paused,
                waiting(
                    &[(1, ItemStatus::Cancelled), (2, ItemStatus::Blocked)],
                    &[2],
                ),
                Some(block_to(BlockReason::DepCancelled, "#1 cancelled")),
            ),
            (
                &dep_paused,
                waiting(&[(1, ItemStatus::Backlog)], &[]),
                Some(block_to(BlockReason::Depends, "#1")),
            ),
            (
                &dep_paused,
                waiting(&[(1, ItemStatus::Done)], &[]),
                Some(Target::Unblock),
            ),
            (
                &dep_paused,
                waiting(&[(2, ItemStatus::Blocked)], &[2]),
                None,
            ),
        ];
        for (status, waiting, want) in table {
            assert_eq!(
                dependency_block(status, &waiting),
                want,
                "{status} {waiting:?}"
            );
        }
        let split = waiting(
            &[
                (4, ItemStatus::Blocked),
                (5, ItemStatus::Backlog),
                (3, ItemStatus::Cancelled),
            ],
            &[4],
        );
        assert_eq!(split.open, vec![5]);
        assert_eq!(split.paused, vec![4]);
        assert_eq!(split.not_done(), 2);
        assert_eq!(split.describe(), "#5 (open), #4 (paused), #3 (cancelled)");
    }

    #[test]
    fn waiting_dependencies_split_open_from_cancelled() {
        let waiting = WaitingDependencies::of(&[
            (1, ItemStatus::Done),
            (4, ItemStatus::Blocked),
            (3, ItemStatus::Cancelled),
            (5, ItemStatus::InProgress),
        ]);
        assert_eq!(waiting.open, vec![4, 5]);
        assert_eq!(waiting.cancelled, vec![3]);
        assert!(waiting.any());
        assert_eq!(waiting.describe(), "#4 (open), #5 (open), #3 (cancelled)");
        assert!(!WaitingDependencies::of(&[(1, ItemStatus::Done)]).any());
    }

    #[test]
    fn an_item_blocked_out_of_progress_takes_no_dependency() {
        let blocked = DepNode {
            returns_to: Some(ReturnTo::InProgress),
            ..node(1, ItemStatus::Blocked)
        };
        assert_eq!(
            check_dependency(&[], blocked, node(2, ItemStatus::Backlog)),
            Err(DepRefusal::BlockedInProgress(1))
        );
        let back = DepNode {
            returns_to: Some(ReturnTo::Backlog),
            ..blocked
        };
        assert_eq!(
            check_dependency(&[], back, node(2, ItemStatus::Backlog)),
            Ok(())
        );
    }

    #[test]
    fn a_self_dependency_is_a_cycle_and_refused() {
        assert_eq!(would_cycle(&[], 1, 1), Some(vec![1, 1]));
        assert_eq!(
            check_dependency(
                &[],
                node(1, ItemStatus::Backlog),
                node(1, ItemStatus::Backlog)
            ),
            Err(DepRefusal::SelfDependency)
        );
    }

    #[test]
    fn a_direct_and_a_long_cycle_give_their_path() {
        assert_eq!(would_cycle(&[(2, 1)], 1, 2), Some(vec![1, 2, 1]));
        assert_eq!(
            would_cycle(&[(2, 3), (3, 4), (4, 1)], 1, 2),
            Some(vec![1, 2, 3, 4, 1])
        );
    }

    #[test]
    fn a_diamond_and_a_chain_are_no_cycle() {
        let edges = [(2, 1), (3, 1), (4, 2), (4, 3)];
        assert_eq!(would_cycle(&edges, 5, 4), None);
        assert_eq!(would_cycle(&edges, 3, 2), None);
        assert_eq!(would_cycle(&[(1, 2)], 2, 3), None);
    }

    #[test]
    fn the_refusal_names_the_cycle() {
        let refusal = check_dependency(
            &[(2, 1)],
            node(1, ItemStatus::Backlog),
            node(2, ItemStatus::Backlog),
        )
        .unwrap_err();
        assert_eq!(refusal, DepRefusal::Cycle(vec![1, 2, 1]));
        assert!(refusal.to_string().contains("#1 -> #2 -> #1"));
        assert!(
            refusal
                .to_string()
                .ends_with("do not add it, or first remove an edge on that path")
        );
    }

    #[test]
    fn only_an_item_in_the_backlog_or_blocked_takes_a_dependency() {
        let dep = node(2, ItemStatus::Backlog);
        for (status, ok) in [
            (ItemStatus::Backlog, true),
            (ItemStatus::Blocked, true),
            (ItemStatus::InProgress, false),
            (ItemStatus::Done, false),
            (ItemStatus::Cancelled, false),
        ] {
            let got = check_dependency(&[], node(1, status), dep);
            assert_eq!(got.is_ok(), ok, "{status}");
            if !ok {
                assert_eq!(got, Err(DepRefusal::ItemStarted { id: 1, status }));
            }
        }
    }

    #[test]
    fn a_cancelled_dependency_is_refused_and_any_other_status_is_allowed() {
        let item = node(1, ItemStatus::Backlog);
        assert_eq!(
            check_dependency(&[], item, node(2, ItemStatus::Cancelled)),
            Err(DepRefusal::DependencyCancelled(2))
        );
        for status in [
            ItemStatus::Backlog,
            ItemStatus::InProgress,
            ItemStatus::Blocked,
            ItemStatus::Done,
        ] {
            assert_eq!(check_dependency(&[], item, node(2, status)), Ok(()));
        }
    }

    #[test]
    fn a_parent_must_be_a_top_level_epic() {
        let epic = ParentFacts {
            id: 9,
            kind: ItemKind::Epic,
            parent: None,
        };
        assert_eq!(check_parent(ItemKind::Item, None), Ok(()));
        assert_eq!(check_parent(ItemKind::Epic, None), Ok(()));
        assert_eq!(check_parent(ItemKind::Item, Some(epic)), Ok(()));
        assert_eq!(
            check_parent(ItemKind::Epic, Some(epic)),
            Err(DepRefusal::EpicWithParent)
        );
        assert_eq!(
            check_parent(
                ItemKind::Item,
                Some(ParentFacts {
                    kind: ItemKind::Item,
                    ..epic
                })
            ),
            Err(DepRefusal::ParentNotEpic(9))
        );
        assert_eq!(
            check_parent(
                ItemKind::Item,
                Some(ParentFacts {
                    parent: Some(3),
                    ..epic
                })
            ),
            Err(DepRefusal::ParentHasParent(9))
        );
    }

    proptest! {
        #[test]
        fn random_adds_through_the_guard_never_leave_a_cycle(
            pairs in proptest::collection::vec((1_i64..8, 1_i64..8), 0..60)
        ) {
            let mut edges: Vec<(i64, i64)> = Vec::new();
            for (item, dep) in pairs {
                let ok = check_dependency(
                    &edges,
                    node(item, ItemStatus::Backlog),
                    node(dep, ItemStatus::Backlog),
                )
                .is_ok();
                if ok && !edges.contains(&(item, dep)) {
                    edges.push((item, dep));
                }
                for &(from, to) in &edges {
                    let without: Vec<_> = edges.iter().copied().filter(|e| *e != (from, to)).collect();
                    prop_assert!(would_cycle(&without, from, to).is_none(), "{edges:?}");
                }
            }
        }
    }
}
