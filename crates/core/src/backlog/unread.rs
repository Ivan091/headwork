//! Unread results (`docs/backlog.md`, "Unread results"): which done items hold a result the user has not looked at.
//!
//! A result is a current `report`, `plan` or `decision` output that an `explore` task or the orchestrator stored. An item is
//! unread while it is done and holds one created after the item's `results_read_at` mark (never marked: any). A cancelled
//! item never counts, an epic's count adds its children's. Pure: the store gathers the facts.

use serde::Serialize;

use super::{BacklogItem, ItemKind, ItemStatus, OutputKind};

/// A current output of a done item, with who made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultOutput {
    /// The item it belongs to.
    pub item: i64,
    /// Its kind.
    pub kind: OutputKind,
    /// When it was stored, in the store's timestamp format.
    pub created_at: String,
    /// Whether an `explore` task stored it.
    pub by_explore_task: bool,
    /// Whether the orchestrator stored it.
    pub by_orchestrator: bool,
}

impl ResultOutput {
    /// Whether it counts as a result the user should look at.
    #[must_use]
    pub const fn qualifies(&self) -> bool {
        matches!(
            self.kind,
            OutputKind::Report | OutputKind::Plan | OutputKind::Decision
        ) && (self.by_explore_task || self.by_orchestrator)
    }
}

/// The newest unread result of an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnreadResult {
    /// The item.
    pub item: i64,
    /// The kind word of its newest unread result.
    pub kind: String,
    /// When that result was stored.
    pub created_at: String,
}

/// The unread results among `items`: one per done item (an epic included, for its own outputs) with a qualifying output in
/// `outputs` newer than its mark, ordered by item id.
#[must_use]
pub fn unread_items(items: &[BacklogItem], outputs: &[ResultOutput]) -> Vec<UnreadResult> {
    let mut found: Vec<UnreadResult> = items
        .iter()
        .filter(|item| item.draft.status.kind() == ItemStatus::Done)
        .filter_map(|item| {
            let mark = item.results_read_at.as_deref();
            outputs
                .iter()
                .filter(|output| output.item == item.id && output.qualifies())
                .filter(|output| mark.is_none_or(|mark| output.created_at.as_str() > mark))
                .max_by(|left, right| left.created_at.cmp(&right.created_at))
                .map(|output| UnreadResult {
                    item: item.id,
                    kind: output.kind.as_str().to_owned(),
                    created_at: output.created_at.clone(),
                })
        })
        .collect();
    found.sort_by_key(|result| result.item);
    found
}

/// How many unread results `item` stands for: its own, and for an epic its children's too.
#[must_use]
pub fn unread_count(item: &BacklogItem, items: &[BacklogItem], unread: &[UnreadResult]) -> usize {
    let own = unread
        .iter()
        .filter(|result| result.item == item.id)
        .count();
    if item.kind != ItemKind::Epic {
        return own;
    }
    own + items
        .iter()
        .filter(|child| child.parent == Some(item.id))
        .map(|child| {
            unread
                .iter()
                .filter(|result| result.item == child.id)
                .count()
        })
        .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backlog::{BacklogDraft, BacklogOwner, BacklogStatus};

    fn item(id: i64, status: BacklogStatus, mark: Option<&str>) -> BacklogItem {
        BacklogItem {
            id,
            position: id,
            task: None,
            kind: ItemKind::Item,
            parent: None,
            deps: Vec::new(),
            title: String::new(),
            night_ok: false,
            groomed: false,
            results_read_at: mark.map(str::to_owned),
            draft: BacklogDraft {
                project: "demo".to_owned(),
                section: None,
                text: "text".to_owned(),
                notes: Vec::new(),
                status,
                owner: BacklogOwner::Agent,
                added: None,
                not_before: None,
                due: None,
                done_on: None,
                done_note: None,
            },
        }
    }

    fn output(
        item: i64,
        kind: OutputKind,
        at: &str,
        explore: bool,
        orchestrator: bool,
    ) -> ResultOutput {
        ResultOutput {
            item,
            kind,
            created_at: at.to_owned(),
            by_explore_task: explore,
            by_orchestrator: orchestrator,
        }
    }

    const EARLY: &str = "2026-12-01T10:00:00.000Z";
    const LATE: &str = "2026-12-05T10:00:00.000Z";

    #[test]
    fn a_done_item_with_a_report_from_an_explorer_is_unread_until_marked() {
        let outputs = [output(1, OutputKind::Report, EARLY, true, false)];
        let never = unread_items(&[item(1, BacklogStatus::Done, None)], &outputs);
        assert_eq!(never.len(), 1, "never marked");
        assert_eq!(never[0].kind, "report");
        let after = unread_items(&[item(1, BacklogStatus::Done, Some(LATE))], &outputs);
        assert!(after.is_empty(), "marked after the output");
        let before = unread_items(
            &[item(
                1,
                BacklogStatus::Done,
                Some("2026-11-30T00:00:00.000Z"),
            )],
            &outputs,
        );
        assert_eq!(before.len(), 1, "a newer output flips it unread");
    }

    #[test]
    fn only_done_items_count_and_cancelled_never_do() {
        let outputs = [
            output(1, OutputKind::Report, EARLY, true, false),
            output(2, OutputKind::Report, EARLY, true, false),
            output(3, OutputKind::Report, EARLY, true, false),
        ];
        let items = [
            item(1, BacklogStatus::InProgress, None),
            item(2, BacklogStatus::Cancelled, None),
            item(3, BacklogStatus::Done, None),
        ];
        let found = unread_items(&items, &outputs);
        assert_eq!(
            found.iter().map(|result| result.item).collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn only_results_of_explorers_and_the_orchestrator_qualify() {
        let items = [item(1, BacklogStatus::Done, None)];
        for (kind, explore, orchestrator, counts) in [
            (OutputKind::Report, false, false, false),
            (OutputKind::PrSummary, true, false, false),
            (OutputKind::Note, true, true, false),
            (OutputKind::Plan, true, false, true),
            (OutputKind::Decision, false, true, true),
        ] {
            let found = unread_items(&items, &[output(1, kind, EARLY, explore, orchestrator)]);
            assert_eq!(
                !found.is_empty(),
                counts,
                "{kind:?} explore={explore} orchestrator={orchestrator}"
            );
        }
    }

    #[test]
    fn the_newest_qualifying_output_is_the_one_reported() {
        let items = [item(1, BacklogStatus::Done, Some(EARLY))];
        let outputs = [
            output(
                1,
                OutputKind::Report,
                "2026-12-02T00:00:00.000Z",
                true,
                false,
            ),
            output(1, OutputKind::Plan, LATE, true, false),
        ];
        let found = unread_items(&items, &outputs);
        assert_eq!(found[0].kind, "plan");
        assert_eq!(found[0].created_at, LATE);
    }

    #[test]
    fn an_epic_adds_its_children() {
        let mut epic = item(1, BacklogStatus::InProgress, None);
        epic.kind = ItemKind::Epic;
        let mut first = item(2, BacklogStatus::Done, None);
        first.parent = Some(1);
        let mut second = item(3, BacklogStatus::Done, None);
        second.parent = Some(1);
        let outputs = [
            output(2, OutputKind::Report, EARLY, true, false),
            output(3, OutputKind::Report, EARLY, true, false),
        ];
        let items = [epic.clone(), first, second];
        let found = unread_items(&items, &outputs);
        assert_eq!(unread_count(&epic, &items, &found), 2);
    }
}
