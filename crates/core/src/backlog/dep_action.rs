//! What each dependency of a waiting item is and what the user can do to start it (`docs/backlog.md`, section 11).
//!
//! Pure: the caller gathers the facts of a dependency ([`DepFacts`]), asks [`dep_action`] for its [`DepState`], and asks
//! [`dep_frontier`] which of an item's transitive dependencies are ready to be started.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::TaskState;
use crate::backlog::{BacklogItem, BacklogOwner, BlockReason, ItemStatus};

/// What starting a dependency does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "epic", rename_all = "snake_case")]
pub enum DepAction {
    /// Spawn an analyzer for an idea never analyzed.
    Analyze,
    /// Start an analyzed item.
    Start,
    /// Approve an analysis under review: the start after the review.
    Approve,
    /// Respawn the task a lost or partial item had.
    Retry,
    /// Start the epic an idea or child waits in; its runner starts the ready children.
    StartEpic(i64),
    /// Take a paused item back; chosen by hand only.
    Resume,
}

impl DepAction {
    /// The verb the confirm and the results show.
    #[must_use]
    pub fn verb(self) -> String {
        match self {
            Self::Analyze => "Analyze".to_owned(),
            Self::Start => "Start".to_owned(),
            Self::Approve => "Approve".to_owned(),
            Self::Retry => "Retry".to_owned(),
            Self::StartEpic(epic) => format!("Start epic #{epic}"),
            Self::Resume => "Resume".to_owned(),
        }
    }
}

/// What the task linked to a dependency in progress is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepWork {
    /// An analyzer writes its plan.
    Analyzing,
    /// Queued.
    Queued,
    /// Working.
    Working,
    /// A pull request is open.
    PrOpen,
    /// Merged, closing.
    Closing,
    /// Parked or interrupted.
    Parked,
    /// The task is gone.
    NoTask,
}

impl DepWork {
    /// What a linked task in `state` is doing.
    #[must_use]
    pub const fn of(state: TaskState) -> Self {
        match state {
            TaskState::Queued => Self::Queued,
            TaskState::InReview => Self::PrOpen,
            TaskState::Merged | TaskState::Closing => Self::Closing,
            TaskState::Parking | TaskState::Parked | TaskState::Interrupted => Self::Parked,
            TaskState::Closed | TaskState::Dropped | TaskState::Failed => Self::NoTask,
            TaskState::Spawning | TaskState::Working | TaskState::NeedsUser => Self::Working,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Analyzing => "analyzing",
            Self::Queued => "queued",
            Self::Working => "working",
            Self::PrOpen => "PR open",
            Self::Closing => "merged, closing",
            Self::Parked => "parked",
            Self::NoTask => "no task",
        }
    }
}

/// The epic an item belongs to and whether it has started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepParent {
    /// The epic's id.
    pub id: i64,
    /// Whether the epic is started or has a go, so its runner starts the children.
    pub started: bool,
}

/// What [`dep_action`] reads of one dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepFacts {
    /// Where it stands.
    pub status: ItemStatus,
    /// Why it is blocked, for a blocked item.
    pub reason: Option<BlockReason>,
    /// Who has to act.
    pub owner: BacklogOwner,
    /// Whether an analysis of it was logged.
    pub analyzed: bool,
    /// Whether a finished analysis blocks it.
    pub analysis_ready: bool,
    /// What its task is doing, for an item in progress.
    pub work: Option<DepWork>,
    /// Its epic, when it belongs to one.
    pub parent: Option<DepParent>,
    /// The first day it may start, when that is still ahead.
    pub held_until: Option<String>,
    /// Whether it is done but not yet in the installed headwork, for the dependent whose edge needs the install.
    pub awaiting_install: bool,
}

/// One dependency: how it stands, what starts it, and why it stays out of "start all".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DepState {
    /// Its state in a few words: `idea`, `analyzed`, `analysis ready`, `working`, `waits`, `paused`.
    pub label: String,
    /// What starts it, when something does.
    pub action: Option<DepAction>,
    /// Why "start all" leaves it out: paused, or held by a future `not_before`.
    pub skip: Option<String>,
}

/// The label of a dependency that is done but not yet in the installed headwork.
pub const AWAITING_INSTALL: &str = "merged, not installed";

fn state(label: &str, action: Option<DepAction>) -> (String, Option<DepAction>) {
    (label.to_owned(), action)
}

fn standing(facts: &DepFacts) -> (String, Option<DepAction>) {
    match (facts.status, facts.reason) {
        (ItemStatus::Done, _) if facts.awaiting_install => state(AWAITING_INSTALL, None),
        (ItemStatus::Done, _) => state("done", None),
        (ItemStatus::Cancelled, _) => state("cancelled", None),
        _ if facts.owner == BacklogOwner::User => state("for you", None),
        (ItemStatus::InProgress, _) => state(facts.work.map_or("working", DepWork::label), None),
        (ItemStatus::Blocked, Some(reason)) => match reason {
            BlockReason::Paused => state("paused", Some(DepAction::Resume)),
            BlockReason::DepPaused => state("waits on paused", None),
            BlockReason::Depends => state("waits", None),
            BlockReason::DepCancelled => state("dep cancelled", None),
            BlockReason::TaskLost => state("task lost", Some(DepAction::Retry)),
            BlockReason::Partial => state("partial", Some(DepAction::Retry)),
            BlockReason::Event => state("event", None),
            BlockReason::Decision if facts.analysis_ready => {
                state("analysis ready", Some(DepAction::Approve))
            }
            BlockReason::Decision => state("decision", None),
        },
        (ItemStatus::Blocked, None) => state("blocked", None),
        (ItemStatus::Backlog, _) => match facts.parent {
            Some(DepParent { id, started: true }) => (format!("epic #{id} runs it"), None),
            Some(DepParent { id, started: false }) => (
                format!("in epic #{id} (not started)"),
                Some(DepAction::StartEpic(id)),
            ),
            None if facts.analyzed => state("analyzed", Some(DepAction::Start)),
            None => state("idea", Some(DepAction::Analyze)),
        },
    }
}

/// What a dependency is and what starts it, by the table of `docs/backlog.md`, section 11.
///
/// A paused dependency and one held by a future `not_before` carry a `skip` reason: they are never in the default
/// selection.
#[must_use]
pub fn dep_action(facts: &DepFacts) -> DepState {
    let (label, action) = standing(facts);
    let skip = if action.is_none() {
        None
    } else if facts.reason == Some(BlockReason::Paused) {
        Some("paused".to_owned())
    } else {
        facts
            .held_until
            .as_ref()
            .map(|date| format!("held until {date}"))
    };
    DepState {
        label,
        action,
        skip,
    }
}

fn waits(item: &BacklogItem, items: &[BacklogItem]) -> bool {
    matches!(
        item.draft.status.kind(),
        ItemStatus::Backlog | ItemStatus::Blocked
    ) && item.deps.iter().any(|dep| {
        items
            .iter()
            .find(|other| other.id == *dep)
            .is_some_and(|other| other.draft.status.kind() != ItemStatus::Done)
            || item.uninstalled_deps.contains(dep)
    })
}

/// The ready frontier of `item`: its transitive dependencies that are not done and wait for nothing open themselves,
/// ascending. It crosses projects and epics; a cancelled dependency is a leaf.
#[must_use]
pub fn dep_frontier(item: i64, items: &[BacklogItem]) -> Vec<i64> {
    let mut frontier = BTreeSet::new();
    let mut seen = BTreeSet::from([item]);
    let mut stack = vec![item];
    while let Some(id) = stack.pop() {
        let Some(current) = items.iter().find(|other| other.id == id) else {
            continue;
        };
        for &dep in &current.deps {
            let Some(found) = items.iter().find(|other| other.id == dep) else {
                continue;
            };
            if found.draft.status.kind() == ItemStatus::Done {
                if current.uninstalled_deps.contains(&dep) && seen.insert(dep) {
                    frontier.insert(dep);
                }
                continue;
            }
            if !seen.insert(dep) {
                continue;
            }
            if found.draft.status.kind() != ItemStatus::Cancelled && waits(found, items) {
                stack.push(dep);
            } else {
                frontier.insert(dep);
            }
        }
    }
    frontier.into_iter().collect()
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::backlog::{BacklogDate, BacklogDraft, BacklogStatus, Block, ItemKind, ReturnTo};

    fn facts(status: ItemStatus) -> DepFacts {
        DepFacts {
            status,
            reason: None,
            owner: BacklogOwner::Agent,
            analyzed: false,
            analysis_ready: false,
            work: None,
            parent: None,
            held_until: None,
            awaiting_install: false,
        }
    }

    fn blocked(reason: BlockReason) -> DepFacts {
        DepFacts {
            reason: Some(reason),
            ..facts(ItemStatus::Blocked)
        }
    }

    fn row(facts: &DepFacts, label: &str, action: Option<DepAction>) {
        let state = dep_action(facts);
        assert_eq!(state.label, label, "label of {facts:?}");
        assert_eq!(state.action, action, "action of {facts:?}");
    }

    #[test]
    fn every_row_of_the_table_has_its_label_and_action() {
        row(&facts(ItemStatus::Done), "done", None);
        row(&facts(ItemStatus::Cancelled), "cancelled", None);
        row(
            &DepFacts {
                owner: BacklogOwner::User,
                ..facts(ItemStatus::Backlog)
            },
            "for you",
            None,
        );
        row(
            &facts(ItemStatus::Backlog),
            "idea",
            Some(DepAction::Analyze),
        );
        row(
            &DepFacts {
                analyzed: true,
                ..facts(ItemStatus::Backlog)
            },
            "analyzed",
            Some(DepAction::Start),
        );
        row(
            &DepFacts {
                analysis_ready: true,
                ..blocked(BlockReason::Decision)
            },
            "analysis ready",
            Some(DepAction::Approve),
        );
        row(&blocked(BlockReason::Decision), "decision", None);
        row(&blocked(BlockReason::Event), "event", None);
        row(&blocked(BlockReason::Depends), "waits", None);
        row(&blocked(BlockReason::DepPaused), "waits on paused", None);
        row(&blocked(BlockReason::DepCancelled), "dep cancelled", None);
        row(
            &blocked(BlockReason::TaskLost),
            "task lost",
            Some(DepAction::Retry),
        );
        row(
            &blocked(BlockReason::Partial),
            "partial",
            Some(DepAction::Retry),
        );
        row(
            &blocked(BlockReason::Paused),
            "paused",
            Some(DepAction::Resume),
        );
    }

    #[test]
    fn an_item_in_progress_names_what_its_task_does() {
        for (work, label) in [
            (DepWork::Analyzing, "analyzing"),
            (DepWork::Queued, "queued"),
            (DepWork::Working, "working"),
            (DepWork::PrOpen, "PR open"),
            (DepWork::Closing, "merged, closing"),
            (DepWork::Parked, "parked"),
            (DepWork::NoTask, "no task"),
        ] {
            row(
                &DepFacts {
                    work: Some(work),
                    ..facts(ItemStatus::InProgress)
                },
                label,
                None,
            );
        }
    }

    #[test]
    fn an_epic_child_starts_through_its_epic_or_not_at_all() {
        let child = |started| DepFacts {
            parent: Some(DepParent { id: 9, started }),
            analyzed: true,
            ..facts(ItemStatus::Backlog)
        };
        row(
            &child(false),
            "in epic #9 (not started)",
            Some(DepAction::StartEpic(9)),
        );
        row(&child(true), "epic #9 runs it", None);
    }

    #[test]
    fn a_paused_or_held_dependency_stays_out_of_the_default_selection() {
        let paused = dep_action(&blocked(BlockReason::Paused));
        assert_eq!(paused.skip.as_deref(), Some("paused"));
        let held = dep_action(&DepFacts {
            held_until: Some("2026-12-20".to_owned()),
            ..facts(ItemStatus::Backlog)
        });
        assert_eq!(held.action, Some(DepAction::Analyze));
        assert_eq!(held.skip.as_deref(), Some("held until 2026-12-20"));
        assert_eq!(dep_action(&facts(ItemStatus::Backlog)).skip, None);
        let moving = dep_action(&DepFacts {
            held_until: Some("2026-12-20".to_owned()),
            work: Some(DepWork::Working),
            ..facts(ItemStatus::InProgress)
        });
        assert_eq!(moving.skip, None, "nothing to skip when there is no action");
    }

    #[test]
    fn a_task_state_maps_to_its_work() {
        assert_eq!(DepWork::of(TaskState::Queued), DepWork::Queued);
        assert_eq!(DepWork::of(TaskState::InReview), DepWork::PrOpen);
        assert_eq!(DepWork::of(TaskState::Merged), DepWork::Closing);
        assert_eq!(DepWork::of(TaskState::Parked), DepWork::Parked);
        assert_eq!(DepWork::of(TaskState::Failed), DepWork::NoTask);
        assert_eq!(DepWork::of(TaskState::Working), DepWork::Working);
    }

    fn node(id: i64, status: BacklogStatus, deps: &[i64]) -> BacklogItem {
        BacklogItem {
            loop_spec: None,
            id,
            position: id,
            task: None,
            kind: ItemKind::Item,
            parent: None,
            deps: deps.to_vec(),
            uninstalled_deps: Vec::new(),
            go_at: None,
            results_read_at: None,
            title: String::new(),
            draft: BacklogDraft {
                project: "p".to_owned(),
                section: None,
                text: format!("item {id}"),
                notes: Vec::new(),
                status,
                owner: BacklogOwner::Agent,
                added: BacklogDate::parse("2026-12-01").ok(),
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn waiting() -> BacklogStatus {
        BacklogStatus::Blocked(Block {
            reason: BlockReason::Depends,
            note: None,
            before: ReturnTo::Backlog,
        })
    }

    #[test]
    fn the_frontier_walks_down_to_the_items_that_wait_for_nothing() {
        let items = vec![
            node(1, waiting(), &[2, 3]),
            node(2, waiting(), &[4]),
            node(3, BacklogStatus::InProgress, &[]),
            node(4, BacklogStatus::Backlog, &[5]),
            node(5, BacklogStatus::Done, &[]),
            node(6, BacklogStatus::Backlog, &[]),
        ];
        assert_eq!(dep_frontier(1, &items), vec![3, 4]);
        assert_eq!(dep_frontier(2, &items), vec![4]);
        assert!(
            dep_frontier(4, &items).is_empty(),
            "its only dependency is done"
        );
        assert!(dep_frontier(6, &items).is_empty(), "it waits for nothing");
        assert!(dep_frontier(99, &items).is_empty(), "an unknown item");
    }

    #[test]
    fn a_cancelled_dependency_is_a_leaf() {
        let items = vec![
            node(1, waiting(), &[2]),
            node(2, BacklogStatus::Cancelled, &[3]),
            node(3, BacklogStatus::Backlog, &[]),
        ];
        assert_eq!(dep_frontier(1, &items), vec![2]);
    }

    proptest! {
        #[test]
        fn the_frontier_never_holds_an_item_that_waits(
            kinds in proptest::collection::vec(0u8..5, 1..12),
            edges in proptest::collection::vec((0usize..12, 0usize..12), 0..30),
        ) {
            let count = kinds.len();
            let mut deps = vec![Vec::new(); count];
            for (from, to) in edges {
                if from < count && to < count && to < from && !deps[from].contains(&(i64::try_from(to).expect("small") + 1)) {
                    deps[from].push(i64::try_from(to).expect("small") + 1);
                }
            }
            let items: Vec<BacklogItem> = kinds
                .iter()
                .enumerate()
                .map(|(index, kind)| {
                    let status = match kind {
                        0 => BacklogStatus::Backlog,
                        1 => BacklogStatus::InProgress,
                        2 => waiting(),
                        3 => BacklogStatus::Done,
                        _ => BacklogStatus::Cancelled,
                    };
                    node(i64::try_from(index).expect("small") + 1, status, &deps[index])
                })
                .collect();
            for item in &items {
                for id in dep_frontier(item.id, &items) {
                    let found = items.iter().find(|other| other.id == id).expect("listed");
                    prop_assert_ne!(found.draft.status.kind(), ItemStatus::Done);
                    prop_assert!(
                        found.draft.status.kind() == ItemStatus::Cancelled || !waits(found, &items),
                        "#{} waits but is on the frontier of #{}", id, item.id
                    );
                }
            }
        }
    }

    #[test]
    fn a_done_dependency_awaiting_the_install_waits_with_no_action_and_holds_the_frontier() {
        let waiting = DepFacts {
            awaiting_install: true,
            ..facts(ItemStatus::Done)
        };
        let state = dep_action(&waiting);
        assert_eq!(
            (state.label.as_str(), state.action, state.skip),
            (AWAITING_INSTALL, None, None)
        );
        assert_eq!(dep_action(&facts(ItemStatus::Done)).label, "done");
        let mut next = node(2, BacklogStatus::Backlog, &[1]);
        let done = node(1, BacklogStatus::Done, &[]);
        assert!(
            dep_frontier(2, &[next.clone(), done.clone()]).is_empty(),
            "met"
        );
        next.uninstalled_deps = vec![1];
        assert_eq!(
            dep_frontier(2, &[next, done]),
            vec![1],
            "done but not installed: it still holds the item"
        );
    }
}
