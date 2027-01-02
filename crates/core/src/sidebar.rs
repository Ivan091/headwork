//! The second line of a session in the sidebar (`docs/zellij.md`, "Sidebar"): its project, its stage and its pull
//! request or epic, built from what headwork stored.

use crate::vocabulary::{ReviewState, TaskState};

/// The most characters of the line.
pub const LINE_CHARS: usize = 40;

/// A task's latest pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinePull {
    /// Its number.
    pub number: i64,
    /// Whether it is open.
    pub open: bool,
    /// Whether it is merged.
    pub merged: bool,
}

/// What a session's line is made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineWork<'a> {
    /// An analysis.
    Analysis,
    /// A part other than a reviewer at work, by its slug after its lead's.
    Part(&'a str),
    /// A build, and the reviewer of one.
    Build {
        /// The task's state.
        state: TaskState,
        /// Its open review's state and round.
        review: Option<(ReviewState, u8)>,
        /// Its latest pull request.
        pull: Option<LinePull>,
        /// The epic of its item.
        epic: Option<i64>,
    },
}

/// The line of a session of `project`, at most [`LINE_CHARS`] characters.
#[must_use]
pub fn sidebar_line(project: &str, work: &LineWork<'_>) -> String {
    let stage = match *work {
        LineWork::Analysis => "analysis".to_owned(),
        LineWork::Part(part) => format!("part {part}"),
        LineWork::Build {
            state,
            review,
            pull,
            epic,
        } => build_stage(state, review, pull, epic),
    };
    let line = format!("{project} \u{b7} {stage}");
    if line.chars().count() <= LINE_CHARS {
        return line;
    }
    let kept: String = line.chars().take(LINE_CHARS - 1).collect();
    format!("{}\u{2026}", kept.trim_end())
}

fn build_stage(
    state: TaskState,
    review: Option<(ReviewState, u8)>,
    pull: Option<LinePull>,
    epic: Option<i64>,
) -> String {
    let numbered = |stage: String| match pull {
        Some(pull) => format!("{stage} \u{b7} PR {}", pull.number),
        None => stage,
    };
    match review {
        Some((ReviewState::Running | ReviewState::Rechecking | ReviewState::Asking, round)) => {
            return numbered(format!("review round {round}"));
        }
        Some((ReviewState::Delivered, _)) => return numbered("fixing review".to_owned()),
        Some((
            ReviewState::Requested
            | ReviewState::Done
            | ReviewState::Cancelled
            | ReviewState::Failed,
            _,
        ))
        | None => {}
    }
    if state == TaskState::Merged || pull.is_some_and(|pull| pull.merged) {
        return numbered("merged".to_owned());
    }
    match (pull, epic) {
        (Some(pull), _) if pull.open => format!("PR {} open", pull.number),
        (_, Some(epic)) => format!("building \u{b7} epic {epic}"),
        (_, None) => "building".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: LinePull = LinePull {
        number: 718,
        open: true,
        merged: false,
    };

    fn build(
        state: TaskState,
        review: Option<(ReviewState, u8)>,
        pull: Option<LinePull>,
        epic: Option<i64>,
    ) -> LineWork<'static> {
        LineWork::Build {
            state,
            review,
            pull,
            epic,
        }
    }

    #[test]
    fn the_line_says_project_stage_and_pull_request_or_epic() {
        let merged = LinePull {
            open: false,
            merged: true,
            ..OPEN
        };
        let closed = LinePull {
            open: false,
            ..OPEN
        };
        let working = TaskState::Working;
        let running = Some((ReviewState::Running, 1));
        let cases = [
            ("headwork", LineWork::Analysis, "headwork \u{b7} analysis"),
            (
                "headwork",
                build(working, None, None, Some(842)),
                "headwork \u{b7} building \u{b7} epic 842",
            ),
            (
                "me-studio",
                build(working, None, None, None),
                "me-studio \u{b7} building",
            ),
            (
                "headwork",
                build(TaskState::InReview, None, Some(OPEN), Some(842)),
                "headwork \u{b7} PR 718 open",
            ),
            (
                "headwork",
                build(working, running, Some(OPEN), None),
                "headwork \u{b7} review round 1 \u{b7} PR 718",
            ),
            (
                "headwork",
                build(working, Some((ReviewState::Rechecking, 2)), None, None),
                "headwork \u{b7} review round 2",
            ),
            (
                "headwork",
                build(working, Some((ReviewState::Delivered, 1)), Some(OPEN), None),
                "headwork \u{b7} fixing review \u{b7} PR 718",
            ),
            (
                "headwork",
                build(working, Some((ReviewState::Requested, 1)), Some(OPEN), None),
                "headwork \u{b7} PR 718 open",
            ),
            (
                "headwork",
                build(TaskState::Merged, None, Some(OPEN), None),
                "headwork \u{b7} merged \u{b7} PR 718",
            ),
            (
                "headwork",
                build(working, None, Some(merged), None),
                "headwork \u{b7} merged \u{b7} PR 718",
            ),
            (
                "headwork",
                build(working, None, Some(closed), Some(842)),
                "headwork \u{b7} building \u{b7} epic 842",
            ),
            (
                "headwork",
                LineWork::Part("docs"),
                "headwork \u{b7} part docs",
            ),
            (
                "claude-config",
                build(working, running, Some(OPEN), None),
                "claude-config \u{b7} review round 1 \u{b7} PR 718",
            ),
        ];
        for (project, work, want) in cases {
            let got = sidebar_line(project, &work);
            assert_eq!(got, want, "{work:?}");
            assert!(got.chars().count() <= LINE_CHARS, "{got:?}");
        }
        let long = sidebar_line(
            "headwork",
            &LineWork::Part("a-very-long-part-name-of-a-lead"),
        );
        assert_eq!(long.chars().count(), LINE_CHARS, "cut: {long}");
    }

    #[test]
    fn an_active_review_wins_over_a_merged_pull_request_and_a_finished_one_does_not() {
        let merged = LinePull {
            open: false,
            merged: true,
            ..OPEN
        };
        let cases = [
            (ReviewState::Running, "review round 2"),
            (ReviewState::Rechecking, "review round 2"),
            (ReviewState::Asking, "review round 2"),
            (ReviewState::Delivered, "fixing review"),
            (ReviewState::Done, "merged"),
        ];
        for (review, stage) in cases {
            let work = build(TaskState::Working, Some((review, 2)), Some(merged), None);
            assert_eq!(
                sidebar_line("headwork", &work),
                format!("headwork \u{b7} {stage} \u{b7} PR 718"),
                "{review:?}"
            );
        }
    }
}
