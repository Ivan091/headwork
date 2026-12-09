//! The flags of a spawn (`close`, `review`, who chose them and why), checked the same way for the CLI and the MCP tools.

use std::path::Path;

use anyhow::{Result, anyhow};
use headwork_core::config::DEFAULT_FLOW;
use headwork_core::flags::{planned_review, review_from_number};
use headwork_core::lifecycle::MergePolicy;
use headwork_core::review::Level;
use headwork_core::{
    Actor, CloseMode, Config, MergeMode, MergeRefusal, PlanMoment, PlannedReview, ProjectName,
    TableFacts,
};
use headwork_store::{ReviewError, Store, Task};

pub use headwork_core::flags::MergeFacts;

/// The merge facts of a start of `kind` in `project`.
///
/// A project the config does not know delivers and has no `done_check`. Reviews run where leads and
/// reviews are enabled, for a lead and a part alike.
#[must_use]
pub fn merge_facts(config: &Config, project: &ProjectName, kind: &str) -> MergeFacts {
    MergeFacts {
        policy: project_policy(config, project),
        done_check: config.project(project).is_some_and(|project| {
            project
                .done_check
                .as_ref()
                .is_some_and(|check| check.kinds.iter().any(|checked| checked == kind))
        }),
        reviews_run: true,
    }
}

/// What the flag table reads for a start of `kind` in `project` (`flags::defaults`).
#[must_use]
pub fn table_facts<'c>(config: &'c Config, project: &ProjectName, kind: &str) -> TableFacts<'c> {
    TableFacts {
        models: &config.models,
        allowed: config.models.allowed.as_slice(),
        main_only: config
            .project(project)
            .is_some_and(|project| project.is_main_only(kind)),
        merge: merge_facts(config, project, kind),
    }
}

fn project_policy(config: &Config, project: &ProjectName) -> MergePolicy {
    config
        .project(project)
        .map_or(MergePolicy::Deliver, |project| project.merge)
}

/// Why `mode` may not stand on the task now: the policy of its project.
///
#[must_use]
pub fn merge_refusal(config: &Config, task: &Task, mode: MergeMode) -> Option<MergeRefusal> {
    merge_facts(config, task.project(), &task.kind).refusal(mode)
}

/// What a spawn's flag arguments resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnFlags {
    /// The close mode: the one named, else the kind's default.
    pub close: CloseMode,
    /// The planned review; none for level 0 or when absent.
    pub review: Option<Level>,
    /// The merge mode: the one named, else the configured default when it may stand, else `ask`.
    pub merge: MergeMode,
}

/// Resolves and checks the flag arguments of a spawn.
///
/// # Errors
///
/// Fails when `review` is above 3 or `merge: auto` is refused for the resolved review plan, the allowed asks or the project's merge policy.
pub fn resolve(
    kind: &str,
    close: Option<CloseMode>,
    review: Option<u8>,
    merge: Option<MergeMode>,
    facts: MergeFacts,
) -> Result<SpawnFlags> {
    let planned = match review {
        Some(number) => review_from_number(number)
            .map_err(|bad| anyhow!("`review` must be 0, 1, 2 or 3, not {bad}"))?,
        None => None,
    };
    let merge = merge.unwrap_or_else(|| facts.unnamed_mode());
    if let Some(refusal) = facts.refusal(merge) {
        return Err(refusal.into());
    }
    Ok(SpawnFlags {
        merge,
        close: close.unwrap_or_else(|| headwork_core::flags::default_close(kind)),
        review: planned,
    })
}

/// The event a planned review logs when it is requested.
pub const EVENT_REVIEW_PLANNED: &str = "review-planned";

/// What happened to a task's planned review at a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedOutcome {
    /// Nothing was planned, or it is not due.
    None,
    /// A review was requested and the plan cleared.
    Requested {
        /// The review's id.
        review: i64,
        /// Its level.
        level: Level,
        /// Its flow.
        flow: String,
    },
    /// A review of the task was already open; the plan was cleared.
    AlreadyOpen,
    /// Neither the kind's flow nor the default flow loaded; the plan was cleared and the task goes on without a review.
    FlowBroken(String),
}

impl PlannedOutcome {
    /// The line telling the lead what was planned, when a review was requested.
    #[must_use]
    pub fn note(&self) -> Option<String> {
        match self {
            Self::Requested {
                review,
                level,
                flow,
            } => Some(format!(
                "headwork: a level-{level} review (review {review}) with the flow {flow} was planned for this task. Commit your \
                 work, then call the headwork `review_start` tool now."
            )),
            Self::FlowBroken(problem) => Some(format!(
                "headwork: a review was planned for this task, but {problem}; the plan is cleared and the task goes on \
                 without a review. Mention it in your final line; no answer is needed."
            )),
            Self::None | Self::AlreadyOpen => None,
        }
    }
}

/// Starts a task's planned review if it is due at `moment`.
///
/// It requests the review exactly as the user's `review N` prompt does,
/// clears the plan in the same store operation and logs `review-planned`. A review already open or a flow that does not
/// load only clears the plan.
///
/// # Errors
///
/// Fails when the store fails.
pub fn start_planned(
    store: &mut Store,
    config: &Config,
    home: &Path,
    task: &Task,
    moment: PlanMoment,
    actor: Actor,
) -> Result<PlannedOutcome> {
    let PlannedReview::Request(level) = planned_review(
        task.shape.review_host(task.id).is_some(),
        task.review_plan,
        moment,
    ) else {
        return Ok(PlannedOutcome::None);
    };
    let mut flow = config.reviews.flow_for(&task.kind).to_owned();
    let allowed = config.project(task.project()).map_or_else(
        || config.models.allowed.clone(),
        |project| config.allowed_models(project),
    );
    let mut loaded = super::flows::load_flow(home, &flow, &allowed).map(drop);
    if loaded.is_err()
        && flow != DEFAULT_FLOW
        && super::flows::load_flow(home, DEFAULT_FLOW, &allowed).is_ok()
    {
        DEFAULT_FLOW.clone_into(&mut flow);
        loaded = Ok(());
    }
    if let Err(problem) = loaded {
        store.clear_review_plan(task.id)?;
        store.append_event(
            actor,
            Some(task.id),
            None,
            EVENT_REVIEW_PLANNED,
            &serde_json::json!({ "level": level.number(), "flow": flow, "error": problem }),
        )?;
        return Ok(PlannedOutcome::FlowBroken(problem));
    }
    match store.request_review(task.id, &flow, level, "", actor) {
        Ok(review) => {
            store.append_event(
                actor,
                Some(task.id),
                None,
                EVENT_REVIEW_PLANNED,
                &serde_json::json!({ "level": level.number(), "flow": flow, "review": review.id }),
            )?;
            Ok(PlannedOutcome::Requested {
                review: review.id,
                level,
                flow,
            })
        }
        Err(ReviewError::Running { .. }) => {
            store.clear_review_plan(task.id)?;
            Ok(PlannedOutcome::AlreadyOpen)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const PLAIN: MergeFacts = MergeFacts {
        policy: MergePolicy::Deliver,
        done_check: false,
        reviews_run: true,
    };
    const HUMAN: MergeFacts = MergeFacts {
        policy: MergePolicy::Human,
        ..PLAIN
    };
    const VIDEO: MergeFacts = MergeFacts {
        done_check: true,
        ..PLAIN
    };

    #[test]
    fn nothing_named_keeps_the_kind_default() {
        let flags = resolve("silent", None, None, None, PLAIN).unwrap();
        assert_eq!(flags.close, CloseMode::Silent);
        assert_eq!(flags.review, None);
        assert_eq!(
            resolve("task", None, None, None, PLAIN).unwrap().close,
            CloseMode::AutoWhenClean
        );
    }

    #[test]
    fn an_explicit_close_beats_the_kind() {
        let flags = resolve("silent", Some(CloseMode::Confirm), None, None, PLAIN).unwrap();
        assert_eq!(flags.close, CloseMode::Confirm);
    }

    #[test]
    fn a_review_above_three_is_refused() {
        assert!(resolve("task", None, Some(4), None, PLAIN).is_err());
        assert!(resolve("task", None, Some(0), None, PLAIN).is_ok());
        let flags = resolve("task", None, Some(2), None, PLAIN).unwrap();
        assert_eq!(flags.review, Some(Level::Standard));
    }

    #[test]
    fn merge_auto_is_refused_only_by_a_human_policy() {
        let auto = Some(MergeMode::Auto);
        for review in [None, Some(0), Some(1), Some(2), Some(3)] {
            assert_eq!(
                resolve("task", None, review, auto, PLAIN).unwrap().merge,
                MergeMode::Auto,
                "{review:?}"
            );
            assert!(
                resolve("task", None, review, auto, HUMAN).is_err(),
                "{review:?}"
            );
            assert!(
                resolve("task", None, review, Some(MergeMode::Ask), HUMAN).is_ok(),
                "{review:?}"
            );
        }
    }

    #[test]
    fn an_unnamed_merge_is_auto_except_for_done_check_kinds_and_human_projects() {
        let merge = |facts, review| resolve("task", None, review, None, facts).unwrap().merge;
        for review in [None, Some(1), Some(2), Some(3)] {
            assert_eq!(merge(PLAIN, review), MergeMode::Auto, "{review:?}");
            assert_eq!(
                merge(VIDEO, review),
                MergeMode::Ask,
                "done_check {review:?}"
            );
            assert_eq!(merge(HUMAN, review), MergeMode::Ask, "human {review:?}");
        }
    }

    #[test]
    fn a_planned_merge_yields_to_the_kept_mode_and_reports_a_refusal() {
        use MergeMode::{Ask, Auto};
        assert_eq!(
            PLAIN.planned_merge(Some(Ask), Some(Auto)),
            (Ask, None),
            "a respawn keeps the user's `merge ask` over the plan"
        );
        assert_eq!(
            PLAIN.planned_merge(None, Some(Ask)),
            (Ask, None),
            "the plan beats the default"
        );
        assert_eq!(
            HUMAN.planned_merge(None, Some(Auto)),
            (Ask, Some(MergeRefusal::HumanPolicy)),
            "a dropped planned mode carries its refusal"
        );
        assert_eq!(
            PLAIN.planned_merge(None, None),
            (Auto, None),
            "nothing named: the flag table's auto, nothing refused"
        );
        assert_eq!(
            VIDEO.planned_merge(None, None),
            (Ask, None),
            "a done_check kind keeps the Good"
        );
    }

    #[test]
    fn merge_facts_read_the_done_check_kinds_and_whether_reviews_run() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let text = std::fs::read_to_string(fixture).unwrap();
        let checked = Config::parse(
            &format!(
                "{text}
[project.me-sim.done_check]
kinds = [\"video\"]
command = [\"check\"]
"
            ),
            "test",
        )
        .unwrap();
        let project = ProjectName::new("me-sim").unwrap();
        let video = merge_facts(&checked, &project, "video");
        assert!(video.done_check, "a done_check kind");
        assert_eq!(
            video.unnamed_mode(),
            MergeMode::Ask,
            "a done_check kind keeps the ask"
        );
        assert!(
            !merge_facts(&checked, &project, "scene").done_check,
            "a kind the check does not list"
        );
    }
}
