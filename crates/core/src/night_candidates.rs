//! The items that can run tonight, by the night runner's own readiness rule (`docs/backlog.md`, section 17), and the
//! chains that would stop the night.
//!
//! Pure: the caller gathers the open items, which of them were analyzed and which projects this machine runs.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::backlog::{BacklogItem, BacklogOwner, BacklogStatus, BlockReason};

/// One item that can run tonight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NightCandidate {
    /// The item.
    pub id: i64,
    /// Its project.
    pub project: String,
    /// Its title, else the start of its text.
    pub title: String,
    /// Whether it carries the night flag already.
    pub flagged: bool,
}

/// Items that wait, directly or through other items, on one item that is not done: one stuck review stops them all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NightChain {
    /// The item the others wait on.
    pub head: i64,
    /// Whether the head can start tonight itself (a candidate), else it is running or blocked.
    pub head_ready: bool,
    /// The items behind it, in id order: ready in every other way.
    pub behind: Vec<i64>,
}

/// What can run tonight.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct NightCandidates {
    /// The candidates in the backlog's order.
    pub ready: Vec<NightCandidate>,
    /// The chains, by head id.
    pub chains: Vec<NightChain>,
}

impl NightCandidates {
    /// The sentence the evening notification and the dashboard show; none when nothing can run.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        if self.ready.is_empty() {
            return None;
        }
        let count = self.ready.len();
        let noun = if count == 1 { "item" } else { "items" };
        let base = format!("{count} {noun} can run tonight");
        let line = match self.chains.iter().find(|chain| chain.head_ready) {
            Some(chain) => format!(
                "{base}; #{} holds {} more behind it, so one stuck review stops them",
                chain.head,
                chain.behind.len()
            ),
            None => base,
        };
        Some(line)
    }
}

/// Whether `item` is ready in every way but its dependencies: top-level, an agent's, analyzed, past its `not_before`,
/// in a project this machine runs, and in the backlog, in its analysis review or waiting on a dependency.
fn eligible(
    item: &BacklogItem,
    analyzed: &BTreeSet<i64>,
    runs_project: &dyn Fn(&str) -> bool,
    today: &str,
) -> bool {
    let draft = &item.draft;
    let status_ok = match &draft.status {
        BacklogStatus::Backlog => true,
        BacklogStatus::Blocked(block) => {
            matches!(block.reason, BlockReason::Decision | BlockReason::Depends)
        }
        BacklogStatus::InProgress | BacklogStatus::Done | BacklogStatus::Cancelled => false,
    };
    status_ok
        && item.parent.is_none()
        && draft.owner == BacklogOwner::Agent
        && analyzed.contains(&item.id)
        && draft
            .not_before
            .as_ref()
            .is_none_or(|date| date.as_str() <= today)
        && runs_project(&draft.project)
}

/// The items that can start tonight and the chains behind unfinished items.
///
/// A candidate is eligible with every dependency done (a dependency missing from `open` counts as done),
/// and sits in the backlog or in its analysis review (blocked `decision`), as the night runner reads it. Items that wait
/// on an item that is not done are not candidates; each unfinished head they wait on, directly or through the next link,
/// with all its own dependencies done, makes a chain when at least one eligible item waits behind it.
#[must_use]
pub fn night_candidates(
    open: &[BacklogItem],
    analyzed: &BTreeSet<i64>,
    runs_project: &dyn Fn(&str) -> bool,
    today: &str,
) -> NightCandidates {
    let by_id: BTreeMap<i64, &BacklogItem> = open.iter().map(|item| (item.id, item)).collect();
    let unfinished = |id: &i64| by_id.contains_key(id);
    let waits_on_unfinished = |item: &BacklogItem| item.deps.iter().any(unfinished);
    let mut ready = Vec::new();
    for item in open {
        let starts = matches!(item.draft.status, BacklogStatus::Backlog)
            || matches!(&item.draft.status, BacklogStatus::Blocked(block) if block.reason == BlockReason::Decision);
        if starts && eligible(item, analyzed, runs_project, today) && !waits_on_unfinished(item) {
            ready.push(NightCandidate {
                id: item.id,
                project: item.draft.project.clone(),
                title: if item.title.is_empty() {
                    item.draft.text.chars().take(80).collect()
                } else {
                    item.title.clone()
                },
                flagged: item.night_ok,
            });
        }
    }
    let waiting: Vec<&BacklogItem> = open
        .iter()
        .filter(|item| eligible(item, analyzed, runs_project, today) && waits_on_unfinished(item))
        .collect();
    let mut behind_of: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for item in &waiting {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<i64> = item.deps.iter().copied().filter(unfinished).collect();
        while let Some(dep) = stack.pop() {
            if !seen.insert(dep) {
                continue;
            }
            if let Some(node) = by_id.get(&dep) {
                stack.extend(node.deps.iter().copied().filter(unfinished));
            }
        }
        for head in seen {
            if by_id
                .get(&head)
                .is_some_and(|node| !waits_on_unfinished(node))
            {
                behind_of.entry(head).or_default().insert(item.id);
            }
        }
    }
    let ready_ids: BTreeSet<i64> = ready.iter().map(|candidate| candidate.id).collect();
    let chains = behind_of
        .into_iter()
        .map(|(head, behind)| NightChain {
            head,
            head_ready: ready_ids.contains(&head),
            behind: behind.into_iter().collect(),
        })
        .collect();
    NightCandidates { ready, chains }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "table tests")]
mod tests {
    use super::*;
    use crate::backlog::{BacklogDate, BacklogDraft, Block, ItemKind, ReturnTo};

    fn item(id: i64) -> BacklogItem {
        BacklogItem {
            id,
            position: id,
            task: None,
            kind: ItemKind::Item,
            parent: None,
            deps: Vec::new(),
            night_ok: false,
            groomed: false,
            results_read_at: None,
            title: format!("item {id}"),
            draft: BacklogDraft {
                project: "headwork".to_owned(),
                section: None,
                text: format!("text {id}"),
                notes: Vec::new(),
                status: BacklogStatus::Backlog,
                owner: BacklogOwner::Agent,
                added: None,
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn blocked(reason: BlockReason) -> BacklogStatus {
        BacklogStatus::Blocked(Block {
            reason,
            note: None,
            before: ReturnTo::Backlog,
        })
    }

    fn run(open: &[BacklogItem], analyzed: &[i64]) -> NightCandidates {
        night_candidates(
            open,
            &analyzed.iter().copied().collect(),
            &|project| project != "other",
            "2026-12-07",
        )
    }

    fn ids(found: &NightCandidates) -> Vec<i64> {
        found.ready.iter().map(|candidate| candidate.id).collect()
    }

    #[test]
    fn a_plain_analyzed_agent_item_is_ready() {
        assert_eq!(ids(&run(&[item(1)], &[1])), vec![1]);
    }

    #[test]
    fn one_rule_each_keeps_an_item_out() {
        let mut user = item(1);
        user.draft.owner = BacklogOwner::User;
        let mut child = item(2);
        child.parent = Some(9);
        let mut later = item(3);
        later.draft.not_before = Some(BacklogDate::parse("2026-12-08").unwrap());
        let mut foreign = item(4);
        foreign.draft.project = "other".to_owned();
        let mut running = item(5);
        running.draft.status = BacklogStatus::InProgress;
        let mut event = item(6);
        event.draft.status = blocked(BlockReason::Event);
        let never_analyzed = item(7);
        let open = [user, child, later, foreign, running, event, never_analyzed];
        let analyzed: Vec<i64> = (1..=6).collect();
        assert_eq!(ids(&run(&open, &analyzed)), Vec::<i64>::new());
    }

    #[test]
    fn today_and_a_past_not_before_pass() {
        let mut today = item(1);
        today.draft.not_before = Some(BacklogDate::parse("2026-12-07").unwrap());
        assert_eq!(ids(&run(&[today], &[1])), vec![1]);
    }

    #[test]
    fn the_analysis_review_is_ready_and_keeps_its_flag() {
        let mut review = item(1);
        review.draft.status = blocked(BlockReason::Decision);
        review.night_ok = true;
        let found = run(&[review], &[1]);
        assert_eq!(ids(&found), vec![1]);
        assert!(found.ready[0].flagged);
    }

    #[test]
    fn a_done_dependency_missing_from_the_open_list_does_not_hold() {
        let mut next = item(2);
        next.deps = vec![1];
        assert_eq!(ids(&run(&[next], &[2])), vec![2]);
    }

    #[test]
    fn a_chain_behind_a_running_item_is_a_warning_not_a_candidate() {
        let mut head = item(1);
        head.draft.status = BacklogStatus::InProgress;
        let mut second = item(2);
        second.deps = vec![1];
        second.draft.status = blocked(BlockReason::Depends);
        let mut third = item(3);
        third.deps = vec![2];
        third.draft.status = blocked(BlockReason::Depends);
        let found = run(&[head, second, third], &[2, 3]);
        assert_eq!(ids(&found), Vec::<i64>::new());
        assert_eq!(
            found.chains,
            vec![NightChain {
                head: 1,
                head_ready: false,
                behind: vec![2, 3]
            }]
        );
        assert_eq!(found.line(), None);
    }

    #[test]
    fn a_ready_head_with_items_behind_it_warns_in_the_line() {
        let head = item(1);
        let mut second = item(2);
        second.deps = vec![1];
        second.draft.status = blocked(BlockReason::Depends);
        let mut third = item(3);
        third.deps = vec![1];
        third.draft.status = blocked(BlockReason::Depends);
        let found = run(&[head, second, third], &[1, 2, 3]);
        assert_eq!(ids(&found), vec![1]);
        assert_eq!(found.chains.len(), 1);
        assert!(found.chains[0].head_ready);
        assert_eq!(found.chains[0].behind, vec![2, 3]);
        assert_eq!(
            found.line().unwrap(),
            "1 item can run tonight; #1 holds 2 more behind it, so one stuck review stops them"
        );
    }

    #[test]
    fn independent_candidates_make_no_chain() {
        let found = run(&[item(1), item(2)], &[1, 2]);
        assert_eq!(ids(&found), vec![1, 2]);
        assert_eq!(found.chains.len(), 0);
        assert_eq!(found.line().unwrap(), "2 items can run tonight");
    }

    #[test]
    fn an_ineligible_item_behind_a_head_is_not_counted() {
        let mut head = item(1);
        head.draft.status = BacklogStatus::InProgress;
        let mut second = item(2);
        second.deps = vec![1];
        second.draft.status = blocked(BlockReason::Depends);
        assert_eq!(run(&[head, second], &[]).chains.len(), 0);
    }
}
