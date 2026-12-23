//! Park and resume on stored statuses (`docs/backlog.md`, section 5 of the workflow proposal): what a resume does with
//! each item that was in progress or lost its task, and the `## Backlog` section of the summary it writes.
//!
//! Pure: the binary reads the facts from the store and carries the decisions out.

use std::fmt::Write as _;

use serde::Serialize;

use crate::backlog::{BlockReason, ItemKind};

/// How many respawns an item gets from headwork (decision D3).
pub const MAX_RESPAWNS: u32 = 1;

/// The task an item is linked to, as far as a resume cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedState {
    /// No task is linked.
    None,
    /// A live task is linked.
    Live,
    /// A task that ended is linked.
    Over,
}

/// Where an item stands when a resume looks at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeStanding {
    /// In progress.
    InProgress,
    /// Blocked `task_lost` while the machine was parked or resuming.
    Lost,
}

/// What a resume knows about one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeFacts {
    /// An item, or an epic.
    pub kind: ItemKind,
    /// Whether it belongs to an epic.
    pub has_parent: bool,
    /// Whether a non-empty brief is stored for it.
    pub has_brief: bool,
    /// How many times headwork respawned it.
    pub respawns: u32,
    /// Its status.
    pub standing: ResumeStanding,
    /// Its linked task.
    pub task: LinkedState,
    /// Whether the task it lost was dropped on purpose (a recorded drop, whatever the task became after).
    pub task_dropped: bool,
}

/// What a resume does with an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeAction {
    /// Nothing: an epic, or an in-progress item with no linked task (the user may have started it by hand).
    Leave,
    /// Its task is live: list it as back in progress.
    Back,
    /// In progress with a linked task that is over: block it `task_lost`.
    Block,
    /// Lost because its task was dropped on purpose: it stays blocked.
    Dropped,
    /// Lost, and headwork may start a task for it once.
    Respawn,
    /// Lost, with nothing to respawn from: the user briefs it.
    NeedsRespawn,
    /// Lost, and already respawned: it stays blocked.
    Spent,
}

/// The decision for one item.
#[must_use]
pub const fn resume_action(facts: &ResumeFacts) -> ResumeAction {
    if matches!(facts.kind, ItemKind::Epic) {
        return ResumeAction::Leave;
    }
    match facts.standing {
        ResumeStanding::InProgress => match facts.task {
            LinkedState::Live => ResumeAction::Back,
            LinkedState::None => ResumeAction::Leave,
            LinkedState::Over => ResumeAction::Block,
        },
        ResumeStanding::Lost => {
            if facts.task_dropped {
                ResumeAction::Dropped
            } else if facts.respawns >= MAX_RESPAWNS {
                ResumeAction::Spent
            } else if facts.has_parent || facts.has_brief {
                ResumeAction::Respawn
            } else {
                ResumeAction::NeedsRespawn
            }
        }
    }
}

/// What the user's retry of a lost item knows about it (`docs/backlog.md`, section 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryFacts {
    /// Its block's reason, when it is blocked.
    pub block: Option<BlockReason>,
    /// Whether it belongs to an epic.
    pub has_parent: bool,
    /// An item, or an epic.
    pub kind: ItemKind,
    /// What a respawn of it starts from.
    pub plan: RetryPlan,
    /// Whether the task its block names, or the one it was stranded by, was its analyzer.
    pub lost_analyzer: bool,
    /// Whether it is in progress with no live task: nothing works on it and no starter picks it up.
    pub stranded: bool,
    /// Whether the task linked to it, when interrupted by a lost session, can be resumed now.
    pub revival: Revival,
}

/// Whether the task linked to an item is interrupted by a lost session (`process-lost`, its session gone) and, when it
/// is, whether it can be resumed at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revival {
    /// No such task: the item is retried only as a lost or partial one.
    None,
    /// Interrupted by a lost session and resumable now.
    Ready,
    /// Interrupted by a lost session, but dispatch is paused or the machine is not in normal mode.
    Paused,
    /// Interrupted by a lost session, but the project has no room for a session now.
    NoRoom,
}

/// What a retry that is admitted does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetryRoute {
    /// Starts a new task for the item from its plan, as a resume's respawn does.
    Respawn,
    /// Resumes the interrupted task of the item in a fresh session at once.
    Resume,
}

/// What a retry respawns an item from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPlan {
    /// An analysis of it was accepted: its stored plan.
    Analyzed,
    /// Never analyzed, but its lost task's own brief is still readable.
    TaskBrief,
    /// Nothing.
    Missing,
}

/// Why the user's retry of an item is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RetryRefusal {
    /// It is not blocked `task_lost` or `partial`, and it is not in progress without a live task.
    #[error(
        "is not blocked by a lost or partial task, is not in progress without a live task and its task \
         is not interrupted by a lost session: only such an item is retried"
    )]
    NotLost,
    /// It belongs to an epic, whose runner respawns it.
    #[error("belongs to an epic: its runner respawns it")]
    EpicChild,
    /// It is an epic.
    #[error("is an epic: re-analyze it, or unblock it so its runner goes on")]
    Epic,
    /// No analysis of it was ever accepted and no brief of its lost task is left to respawn from.
    #[error(
        "was never analyzed and its lost task's brief is gone: re-analyze it, or spawn a task for it with `spawn --backlog`"
    )]
    NotAnalyzed,
    /// The task it lost was its analyzer.
    #[error("lost its analyzer: re-analyze it; a retry would start work no one reviewed")]
    LostAnalyzer,
    /// Its task is interrupted by a lost session, but dispatch is paused.
    #[error(
        "its task is interrupted by a lost session, but dispatch is paused: the tick resumes it once dispatch runs again, \
         or resume it by hand with `headwork resume --despite-pause`"
    )]
    Paused,
    /// Its task is interrupted by a lost session, but there is no room to resume it now.
    #[error(
        "its task is interrupted by a lost session, but its project has no room for a session now: the tick resumes it once there is"
    )]
    NoRoom,
}

/// Why the user may not retry an item, or `None` when the retry is admitted.
///
/// Checked in this order: it is blocked `task_lost` or `partial` or is in progress with no live task, it belongs to no epic
/// (a stranded child is admitted: its runner never picks an item in progress up again), it is no epic, it was analyzed or
/// its lost task's brief is readable (an item spawned straight from a brief respawns from it),
/// and the task it lost was not its analyzer (a retry never starts work no one reviewed).
///
/// The retry is the user's own act, so it ignores what keeps a resume from respawning: the respawn cap
/// ([`MAX_RESPAWNS`]) and the drop of the lost task (`task_dropped`), since the user's retry overrides a drop. It is
/// counted as a respawn all the same.
#[must_use]
pub const fn retry_refusal(facts: &RetryFacts) -> Option<RetryRefusal> {
    let lost = matches!(
        facts.block,
        Some(BlockReason::TaskLost | BlockReason::Partial)
    );
    if !lost && !facts.stranded {
        Some(RetryRefusal::NotLost)
    } else if facts.has_parent && !facts.stranded {
        Some(RetryRefusal::EpicChild)
    } else if matches!(facts.kind, ItemKind::Epic) {
        Some(RetryRefusal::Epic)
    } else if matches!(facts.plan, RetryPlan::Missing) {
        Some(RetryRefusal::NotAnalyzed)
    } else if facts.lost_analyzer {
        Some(RetryRefusal::LostAnalyzer)
    } else {
        None
    }
}

/// What the user's retry of an item does, or why it is refused.
///
/// An item whose linked task is interrupted by a lost session (`process-lost`, session gone) has its task resumed at
/// once when it can be ([`Revival::Ready`]), and is refused with the reason when dispatch is paused or there is no room;
/// a top-level plain item only (an epic's child is its runner's, an epic is no task's). Any other item is retried as
/// [`retry_refusal`] says, and respawns.
///
/// # Errors
///
/// The refusal, as above.
pub const fn retry_route(facts: &RetryFacts) -> Result<RetryRoute, RetryRefusal> {
    if matches!(facts.revival, Revival::None) {
        return match retry_refusal(facts) {
            Some(refusal) => Err(refusal),
            None => Ok(RetryRoute::Respawn),
        };
    }
    if facts.has_parent {
        return Err(RetryRefusal::EpicChild);
    }
    if matches!(facts.kind, ItemKind::Epic) {
        return Err(RetryRefusal::Epic);
    }
    match facts.revival {
        Revival::Paused => Err(RetryRefusal::Paused),
        Revival::NoRoom => Err(RetryRefusal::NoRoom),
        Revival::Ready | Revival::None => Ok(RetryRoute::Resume),
    }
}

/// An item whose task came back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackInProgress {
    /// The item.
    pub item: i64,
    /// Its text.
    pub text: String,
    /// Its task.
    pub task: String,
    /// What became of the task at the resume, when it was one of those resumed.
    pub outcome: Option<String>,
}

/// An item headwork started a new task for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Respawned {
    /// The item.
    pub item: i64,
    /// Its text.
    pub text: String,
    /// The task it lost, when known.
    pub old_task: Option<String>,
    /// The new task.
    pub task: String,
}

/// Why a lost item was not respawned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum NotRespawned {
    /// It has no brief to start from.
    Needed,
    /// It was respawned already.
    Spent,
    /// Its task was dropped on purpose.
    Dropped,
    /// The epic runner re-planned its block already.
    Replanned,
    /// The task it lost was its analyzer (`docs/backlog.md`, section 15): the user analyzes it again.
    Reanalyze,
    /// The respawn was tried and failed.
    Failed(String),
}

/// An item that stays blocked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StillBlocked {
    /// The item.
    pub item: i64,
    /// Its text.
    pub text: String,
    /// Its block note.
    pub note: Option<String>,
    /// Why no task was started.
    pub why: NotRespawned,
}

/// Everything a resume did to the backlog, for the summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BacklogSection {
    /// Items whose task came back.
    pub back: Vec<BackInProgress>,
    /// Items respawned.
    pub respawned: Vec<Respawned>,
    /// Items still blocked.
    pub blocked: Vec<StillBlocked>,
    /// Tasks the epic runner started.
    pub started: Vec<String>,
    /// Tasks dropped because their item ended while parked.
    pub dropped: Vec<String>,
    /// What went wrong.
    pub errors: Vec<String>,
}

impl BacklogSection {
    /// Whether nothing happened.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.back.is_empty()
            && self.respawned.is_empty()
            && self.blocked.is_empty()
            && self.started.is_empty()
            && self.dropped.is_empty()
            && self.errors.is_empty()
    }
}

const TEXT_CHARS: usize = 100;

/// `text` on one line, cut to 100 characters.
#[must_use]
pub fn one_line_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TEXT_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(TEXT_CHARS).collect();
    cut.push_str("...");
    cut
}

fn heading(out: &mut String, title: &str) {
    let _ = writeln!(out, "\n### {title}\n");
}

/// The `## Backlog` section of the resume summary, one line per entry; empty lists are left out.
#[must_use]
pub fn render_backlog_section(section: &BacklogSection) -> String {
    let mut out = String::from("\n## Backlog\n");
    if section.is_empty() {
        out.push_str("\nnothing changed\n");
        return out;
    }
    if !section.back.is_empty() {
        heading(&mut out, "Back in progress");
        for entry in &section.back {
            let outcome = entry
                .outcome
                .as_ref()
                .map_or_else(String::new, |outcome| format!(" ({outcome})"));
            let _ = writeln!(
                out,
                "- #{} {}: task {}{outcome}",
                entry.item,
                one_line_text(&entry.text),
                entry.task
            );
        }
    }
    if !section.respawned.is_empty() {
        heading(&mut out, "Respawned");
        for entry in &section.respawned {
            let old = entry
                .old_task
                .as_ref()
                .map_or_else(|| "its lost task".to_owned(), Clone::clone);
            let _ = writeln!(
                out,
                "- #{} {}: respawned as {} after {old}",
                entry.item,
                one_line_text(&entry.text),
                entry.task
            );
        }
    }
    if !section.blocked.is_empty() {
        heading(&mut out, "Still blocked");
        for entry in &section.blocked {
            let why = match &entry.why {
                NotRespawned::Needed => {
                    "needs a respawn: it has no brief, so brief it and spawn it".to_owned()
                }
                NotRespawned::Spent => "respawn spent: it was respawned once already".to_owned(),
                NotRespawned::Dropped => {
                    "its task was dropped on purpose; not respawned".to_owned()
                }
                NotRespawned::Replanned => "re-planned by the epic runner".to_owned(),
                NotRespawned::Reanalyze => {
                    "its analyzer was lost; re-analyze it with `backlog analyze`".to_owned()
                }
                NotRespawned::Failed(error) => format!("respawn failed: {}", one_line_text(error)),
            };
            let note = entry
                .note
                .as_ref()
                .map_or_else(String::new, |note| format!(" [{}]", one_line_text(note)));
            let _ = writeln!(
                out,
                "- #{} {}{note}: {why}",
                entry.item,
                one_line_text(&entry.text)
            );
        }
    }
    if !section.started.is_empty() {
        heading(&mut out, "Started by the runner");
        for task in &section.started {
            let _ = writeln!(out, "- {task}");
        }
    }
    if !section.dropped.is_empty() {
        heading(&mut out, "Dropped, their item ended while parked");
        for line in &section.dropped {
            let _ = writeln!(out, "- {}", one_line_text(line));
        }
    }
    if !section.errors.is_empty() {
        heading(&mut out, "Errors");
        for error in &section.errors {
            let _ = writeln!(out, "- {}", error.replace('\n', " "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn facts(
        kind: ItemKind,
        standing: ResumeStanding,
        task: LinkedState,
        parent: bool,
        brief: bool,
        respawns: u32,
        task_dropped: bool,
    ) -> ResumeFacts {
        ResumeFacts {
            kind,
            has_parent: parent,
            has_brief: brief,
            respawns,
            standing,
            task,
            task_dropped,
        }
    }

    #[test]
    fn each_standing_gets_its_action() {
        use ItemKind::{Epic, Item};
        use LinkedState as L;
        use ResumeAction as A;
        use ResumeStanding::{InProgress, Lost};
        let cases = [
            (Epic, InProgress, L::Live, false, false, 0, false, A::Leave),
            (Epic, Lost, L::None, false, true, 0, false, A::Leave),
            (Item, InProgress, L::Live, false, false, 0, false, A::Back),
            (Item, InProgress, L::Over, false, false, 0, false, A::Block),
            (Item, InProgress, L::None, false, false, 0, false, A::Leave),
            (Item, InProgress, L::None, true, false, 0, false, A::Leave),
            (Item, InProgress, L::Over, true, false, 0, false, A::Block),
            (Item, Lost, L::None, true, false, 0, false, A::Respawn),
            (Item, Lost, L::None, false, true, 0, false, A::Respawn),
            (Item, Lost, L::None, false, false, 0, false, A::NeedsRespawn),
            (Item, Lost, L::None, true, true, 1, false, A::Spent),
            (Item, Lost, L::None, false, false, 2, false, A::Spent),
            (Item, Lost, L::None, false, true, 0, true, A::Dropped),
            (Item, Lost, L::None, true, true, 0, true, A::Dropped),
            (Item, Lost, L::None, true, true, 1, true, A::Dropped),
            (Item, InProgress, L::Over, false, false, 0, true, A::Block),
        ];
        for (kind, standing, task, parent, brief, respawns, dropped, want) in cases {
            assert_eq!(
                resume_action(&facts(
                    kind, standing, task, parent, brief, respawns, dropped
                )),
                want,
                "{kind:?} {standing:?} {task:?} parent {parent} brief {brief} respawns {respawns} dropped {dropped}"
            );
        }
    }

    #[test]
    fn a_retry_admits_only_an_analyzed_top_level_item_that_lost_a_worker() {
        use BlockReason::{Decision, Depends, Partial, TaskLost};
        use ItemKind::{Epic, Item};
        use RetryRefusal as R;
        let cases = [
            (Some(TaskLost), false, Item, true, false, None),
            (Some(Partial), false, Item, true, false, None),
            (None, false, Item, true, false, Some(R::NotLost)),
            (Some(Decision), false, Item, true, false, Some(R::NotLost)),
            (Some(Depends), true, Epic, false, true, Some(R::NotLost)),
            (Some(TaskLost), true, Item, true, false, Some(R::EpicChild)),
            (Some(TaskLost), true, Epic, false, true, Some(R::EpicChild)),
            (Some(TaskLost), false, Epic, true, false, Some(R::Epic)),
            (Some(Partial), false, Epic, false, true, Some(R::Epic)),
            (
                Some(TaskLost),
                false,
                Item,
                false,
                false,
                Some(R::NotAnalyzed),
            ),
            (
                Some(Partial),
                false,
                Item,
                false,
                true,
                Some(R::NotAnalyzed),
            ),
            (
                Some(TaskLost),
                false,
                Item,
                true,
                true,
                Some(R::LostAnalyzer),
            ),
            (
                Some(Partial),
                false,
                Item,
                true,
                true,
                Some(R::LostAnalyzer),
            ),
        ];
        for (block, has_parent, kind, analyzed, lost_analyzer, want) in cases {
            let facts = RetryFacts {
                block,
                has_parent,
                kind,
                plan: if analyzed {
                    RetryPlan::Analyzed
                } else {
                    RetryPlan::Missing
                },
                lost_analyzer,
                stranded: false,
                revival: Revival::None,
            };
            assert_eq!(retry_refusal(&facts), want, "{facts:?}");
        }
        let from_brief = RetryFacts {
            block: Some(TaskLost),
            has_parent: false,
            kind: Item,
            plan: RetryPlan::TaskBrief,
            lost_analyzer: false,
            stranded: false,
            revival: Revival::None,
        };
        assert_eq!(
            retry_refusal(&from_brief),
            None,
            "respawn from the task's brief"
        );
        assert_eq!(
            retry_refusal(&RetryFacts {
                lost_analyzer: true,
                ..from_brief
            }),
            Some(R::LostAnalyzer),
            "an analyzer's brief is no plan"
        );
        assert!(
            RetryRefusal::LostAnalyzer
                .to_string()
                .starts_with("lost its analyzer"),
            "the ops prefix the item id"
        );
        assert!(
            !RetryRefusal::NotLost.to_string().contains('#'),
            "no item id in core"
        );
    }

    fn route_of(
        revival: Revival,
        block: Option<BlockReason>,
        has_parent: bool,
        kind: ItemKind,
    ) -> Result<RetryRoute, RetryRefusal> {
        retry_route(&RetryFacts {
            block,
            has_parent,
            kind,
            plan: RetryPlan::Analyzed,
            lost_analyzer: false,
            stranded: false,
            revival,
        })
    }

    #[test]
    fn a_retry_resumes_an_interrupted_task_at_once_or_says_why_not() {
        use ItemKind::{Epic, Item};
        let lost = Some(BlockReason::TaskLost);
        assert_eq!(
            route_of(Revival::Ready, None, false, Item),
            Ok(RetryRoute::Resume)
        );
        assert_eq!(
            route_of(Revival::Ready, lost, false, Item),
            Ok(RetryRoute::Resume)
        );
        assert_eq!(
            route_of(Revival::Paused, None, false, Item),
            Err(RetryRefusal::Paused)
        );
        assert_eq!(
            route_of(Revival::NoRoom, None, false, Item),
            Err(RetryRefusal::NoRoom)
        );
        assert_eq!(
            route_of(Revival::Ready, None, true, Item),
            Err(RetryRefusal::EpicChild)
        );
        assert_eq!(
            route_of(Revival::Ready, None, false, Epic),
            Err(RetryRefusal::Epic)
        );
    }

    #[test]
    fn a_retry_without_an_interrupted_task_is_the_lost_item_rule() {
        use ItemKind::Item;
        let lost = Some(BlockReason::TaskLost);
        assert_eq!(
            route_of(Revival::None, None, false, Item),
            Err(RetryRefusal::NotLost)
        );
        assert_eq!(
            route_of(Revival::None, lost, false, Item),
            Ok(RetryRoute::Respawn)
        );
        let never_analyzed = RetryFacts {
            block: Some(BlockReason::Partial),
            has_parent: false,
            kind: Item,
            plan: RetryPlan::Missing,
            lost_analyzer: false,
            stranded: false,
            revival: Revival::None,
        };
        assert_eq!(retry_route(&never_analyzed), Err(RetryRefusal::NotAnalyzed));
    }

    #[test]
    fn a_stranded_item_is_retried_and_a_stranded_child_too() {
        let stranded = RetryFacts {
            block: None,
            has_parent: false,
            kind: ItemKind::Item,
            plan: RetryPlan::Analyzed,
            lost_analyzer: false,
            stranded: true,
            revival: Revival::None,
        };
        assert_eq!(retry_route(&stranded), Ok(RetryRoute::Respawn));
        assert_eq!(
            retry_route(&RetryFacts {
                has_parent: true,
                ..stranded
            }),
            Ok(RetryRoute::Respawn)
        );
        assert_eq!(
            retry_route(&RetryFacts {
                kind: ItemKind::Epic,
                ..stranded
            }),
            Err(RetryRefusal::Epic)
        );
    }

    #[test]
    fn an_empty_section_says_nothing_changed() {
        let text = render_backlog_section(&BacklogSection::default());
        assert!(text.contains("## Backlog"), "{text}");
        assert!(text.contains("nothing changed"), "{text}");
    }

    #[test]
    fn only_the_filled_lists_are_rendered_one_line_each() {
        let section = BacklogSection {
            back: vec![BackInProgress {
                item: 3,
                text: "Fix  the\nthing".to_owned(),
                task: "p-fix".to_owned(),
                outcome: Some("new session".to_owned()),
            }],
            respawned: vec![Respawned {
                item: 4,
                text: "Other".to_owned(),
                old_task: Some("p-old".to_owned()),
                task: "p-new".to_owned(),
            }],
            blocked: vec![
                StillBlocked {
                    item: 5,
                    text: "A".to_owned(),
                    note: Some("old task p-x".to_owned()),
                    why: NotRespawned::Needed,
                },
                StillBlocked {
                    item: 6,
                    text: "B".to_owned(),
                    note: None,
                    why: NotRespawned::Spent,
                },
                StillBlocked {
                    item: 9,
                    text: "E".to_owned(),
                    note: None,
                    why: NotRespawned::Dropped,
                },
                StillBlocked {
                    item: 8,
                    text: "D".to_owned(),
                    note: None,
                    why: NotRespawned::Replanned,
                },
                StillBlocked {
                    item: 7,
                    text: "C".to_owned(),
                    note: None,
                    why: NotRespawned::Failed("no room".to_owned()),
                },
            ],
            started: vec!["p-child".to_owned()],
            dropped: Vec::new(),
            errors: vec!["bad\nthing".to_owned()],
        };
        let text = render_backlog_section(&section);
        assert!(
            text.contains("- #3 Fix the thing: task p-fix (new session)"),
            "{text}"
        );
        assert!(
            text.contains("- #4 Other: respawned as p-new after p-old"),
            "{text}"
        );
        assert!(text.contains("needs a respawn"), "{text}");
        assert!(text.contains("respawn spent"), "{text}");
        assert!(text.contains("respawn failed: no room"), "{text}");
        assert!(text.contains("re-planned by the epic runner"), "{text}");
        assert!(
            text.contains("its task was dropped on purpose; not respawned"),
            "{text}"
        );
        assert!(text.contains("- p-child"), "{text}");
        assert!(!text.contains("Dropped"), "{text}");
        assert!(text.contains("- bad thing"), "{text}");
        assert!(!text.contains("nothing changed"), "{text}");
    }

    #[test]
    fn long_texts_are_cut() {
        let section = BacklogSection {
            back: vec![BackInProgress {
                item: 1,
                text: "x".repeat(300),
                task: "t".to_owned(),
                outcome: None,
            }],
            ..BacklogSection::default()
        };
        let text = render_backlog_section(&section);
        assert!(text.contains("..."), "{text}");
        assert!(text.len() < 250, "{text}");
    }
}
