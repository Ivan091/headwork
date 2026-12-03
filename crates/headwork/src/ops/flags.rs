//! The flags of a spawn (`close`, `review`, who chose them and why), checked the same way for the CLI and the MCP tools.

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use headwork_core::config::DEFAULT_FLOW;
use headwork_core::flags::{check_decision, check_merge, planned_review, review_from_number};
use headwork_core::lifecycle::MergePolicy;
use headwork_core::review::Level;
use headwork_core::{
    Actor, CloseMode, Config, DecidedBy, FlagDecision, MergeMode, MergeRefusal, PlanMoment,
    PlannedReview, ProjectName,
};
use headwork_store::{EVENT_ALLOW_ASK, ReviewError, Store, Task};

/// The facts about a spawn, besides its review, that decide whether `merge: auto` may stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeFacts {
    /// Who merges the project's pull requests.
    pub policy: MergePolicy,
    /// Whether the task has `allow_ask` commands.
    pub allow_asks: bool,
    /// The mode the configuration gives a spawn that names none (`[merge]`).
    pub default_merge: MergeMode,
}

impl MergeFacts {
    /// The facts of a spawn of `kind` in `project` with or without allow-asks; a project the config does not know
    /// delivers.
    #[must_use]
    pub fn of_spawn(config: &Config, project: &ProjectName, kind: &str, allow_asks: bool) -> Self {
        Self {
            policy: project_policy(config, project),
            allow_asks,
            default_merge: config.merge.mode_for(config.project(project), kind),
        }
    }

    /// The planned mode `named` when `check_merge` lets it stand for `review`, else [`Self::unnamed_mode`].
    #[must_use]
    pub const fn named_or_default(
        self,
        named: Option<MergeMode>,
        review: Option<Level>,
    ) -> MergeMode {
        match named {
            Some(mode) if check_merge(mode, self.policy, review, self.allow_asks).is_ok() => mode,
            Some(_) | None => self.unnamed_mode(review),
        }
    }

    /// The merge mode of a spawn that names none: the configured default when `check_merge` lets it stand for `review`,
    /// else `ask`, so a default never refuses a spawn.
    #[must_use]
    pub const fn unnamed_mode(self, review: Option<Level>) -> MergeMode {
        if check_merge(self.default_merge, self.policy, review, self.allow_asks).is_ok() {
            self.default_merge
        } else {
            MergeMode::Ask
        }
    }
}

fn project_policy(config: &Config, project: &ProjectName) -> MergePolicy {
    config
        .project(project)
        .map_or(MergePolicy::Deliver, |project| project.merge)
}

/// Why `mode` may not stand on the task now, from the facts a spawn checks.
///
/// The review is the task's planned one, else its newest review that is not cancelled; the asks are whether it has an
/// `allow-ask` event; the policy is its project's.
///
/// # Errors
///
/// Fails when the store does.
pub fn merge_refusal(
    store: &Store,
    config: &Config,
    task: &Task,
    mode: MergeMode,
) -> Result<Option<MergeRefusal>> {
    let review = match task.review_plan {
        Some(level) => Some(level),
        None => store.newest_review_level(task.id)?,
    };
    let facts = MergeFacts {
        policy: project_policy(config, task.project()),
        allow_asks: store
            .seconds_since_event(task.id, EVENT_ALLOW_ASK)?
            .is_some(),
        default_merge: MergeMode::Ask,
    };
    Ok(check_merge(mode, facts.policy, review, facts.allow_asks).err())
}

/// What a spawn's flag arguments resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnFlags {
    /// The close mode: the one named, else the kind's default.
    pub close: CloseMode,
    /// The planned review; none for level 0 or when absent.
    pub review: Option<Level>,
    /// How the flags were chosen, when the spawn named `close`, `review` or `merge`.
    pub decision: Option<FlagDecision>,
    /// The merge mode: the one named, else the configured default when it may stand, else `ask`.
    pub merge: MergeMode,
}

/// Resolves and checks the flag arguments of a spawn.
///
/// # Errors
///
/// Fails when `review` is above 3, `decided_by` is not `user` or `judged`, a judged choice has no reason, or `merge: auto`
/// is refused for the resolved review plan, the allowed asks or the project's merge policy.
pub fn resolve(
    kind: &str,
    close: Option<CloseMode>,
    review: Option<u8>,
    merge: Option<MergeMode>,
    facts: MergeFacts,
    decided_by: Option<&str>,
    reason: Option<&str>,
) -> Result<SpawnFlags> {
    let planned = match review {
        Some(number) => review_from_number(number)
            .map_err(|bad| anyhow!("`review` must be 0, 1, 2 or 3, not {bad}"))?,
        None => None,
    };
    let decided_by = match decided_by {
        Some(word) => match DecidedBy::parse(word) {
            Some(by) => Some(by),
            None => bail!("`decided_by` must be `user` or `judged`, not `{word}`"),
        },
        None => None,
    };
    let decision = check_decision(
        close.is_some() || review.is_some() || merge.is_some(),
        decided_by,
        reason,
    )?;
    let merge = merge.unwrap_or_else(|| facts.unnamed_mode(planned));
    check_merge(merge, facts.policy, planned, facts.allow_asks)?;
    Ok(SpawnFlags {
        merge,
        close: close.unwrap_or_else(|| CloseMode::default_for(kind)),
        review: planned,
        decision,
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
        task.shape.is_lead(),
        config.reviews.enabled,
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
        let task = &store.task(task.id)?;
        if task.merge == MergeMode::Auto
            && merge_refusal(store, config, task, MergeMode::Auto)?.is_some()
        {
            store.set_task_merge(task.id, MergeMode::Ask, DecidedBy::Judged, actor)?;
        }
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
        allow_asks: false,
        default_merge: MergeMode::Ask,
    };
    const WITH_ASKS: MergeFacts = MergeFacts {
        policy: MergePolicy::Deliver,
        allow_asks: true,
        default_merge: MergeMode::Ask,
    };
    const HUMAN: MergeFacts = MergeFacts {
        policy: MergePolicy::Human,
        allow_asks: false,
        default_merge: MergeMode::Ask,
    };

    #[test]
    fn nothing_named_keeps_the_kind_default() {
        let flags = resolve("silent", None, None, None, PLAIN, None, None).unwrap();
        assert_eq!(flags.close, CloseMode::Silent);
        assert_eq!(flags.review, None);
        assert_eq!(flags.decision, None);
        assert_eq!(
            resolve("task", None, None, None, PLAIN, None, None)
                .unwrap()
                .close,
            CloseMode::AutoWhenClean
        );
    }

    #[test]
    fn an_explicit_close_beats_the_kind() {
        let flags = resolve(
            "silent",
            Some(CloseMode::Confirm),
            None,
            None,
            PLAIN,
            Some("user"),
            None,
        )
        .unwrap();
        assert_eq!(flags.close, CloseMode::Confirm);
    }

    #[test]
    fn judged_flags_need_a_reason() {
        assert!(
            resolve(
                "task",
                Some(CloseMode::Silent),
                None,
                None,
                PLAIN,
                Some("judged"),
                None
            )
            .is_err()
        );
        assert!(resolve("task", None, Some(2), None, PLAIN, None, None).is_err());
        let flags = resolve(
            "task",
            None,
            Some(2),
            None,
            PLAIN,
            Some("judged"),
            Some("new schema"),
        )
        .unwrap();
        assert_eq!(flags.review, Some(Level::Standard));
        assert!(resolve("task", None, Some(0), None, PLAIN, Some("user"), None).is_ok());
        assert!(resolve("task", None, Some(4), None, PLAIN, Some("user"), None).is_err());
        assert!(resolve("task", None, None, None, PLAIN, Some("sure"), None).is_err());
    }

    #[test]
    fn merge_auto_is_checked_against_the_review_and_asks() {
        let auto = Some(MergeMode::Auto);
        let user = Some("user");
        assert!(resolve("task", None, None, auto, PLAIN, user, None).is_err());
        assert!(resolve("task", None, Some(3), auto, PLAIN, user, None).is_err());
        assert!(resolve("task", None, Some(2), auto, WITH_ASKS, user, None).is_err());
        assert!(resolve("task", None, Some(2), auto, PLAIN, None, None).is_err());
        assert!(resolve("task", None, Some(2), auto, HUMAN, user, None).is_err());
        assert!(
            resolve(
                "task",
                None,
                Some(2),
                Some(MergeMode::Ask),
                HUMAN,
                user,
                None
            )
            .is_ok()
        );
        let flags = resolve("task", None, Some(2), auto, PLAIN, user, None).unwrap();
        assert_eq!(flags.merge, MergeMode::Auto);
        assert_eq!(
            resolve("task", None, None, None, PLAIN, None, None)
                .unwrap()
                .merge,
            MergeMode::Ask
        );
    }

    #[test]
    fn an_unnamed_merge_takes_the_configured_default_only_where_it_may_stand() {
        let auto = MergeFacts {
            default_merge: MergeMode::Auto,
            ..PLAIN
        };
        let merge = |facts, review| {
            resolve("task", None, review, None, facts, Some("user"), None)
                .unwrap()
                .merge
        };
        assert_eq!(merge(auto, Some(2)), MergeMode::Auto);
        assert_eq!(merge(auto, Some(1)), MergeMode::Auto);
        assert_eq!(merge(auto, None), MergeMode::Ask);
        assert_eq!(merge(auto, Some(3)), MergeMode::Ask);
        assert_eq!(
            merge(
                MergeFacts {
                    allow_asks: true,
                    ..auto
                },
                Some(2)
            ),
            MergeMode::Ask
        );
        assert_eq!(
            merge(
                MergeFacts {
                    policy: MergePolicy::Human,
                    ..auto
                },
                Some(2)
            ),
            MergeMode::Ask
        );
    }

    #[test]
    fn of_spawn_reads_the_default_by_project_and_kind() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let base = std::fs::read_to_string(fixture).unwrap();
        let text = format!(
            "[merge]
default = \"auto\"
[merge.kinds]
video = \"ask\"
{base}"
        );
        let config = Config::parse(&text, "test").unwrap();
        let project = ProjectName::new("me-sim").unwrap();
        let mode = |kind: &str, asks| {
            MergeFacts::of_spawn(&config, &project, kind, asks).unnamed_mode(Some(Level::Standard))
        };
        assert_eq!(mode("code", false), MergeMode::Auto);
        assert_eq!(mode("video", false), MergeMode::Ask);
        assert_eq!(mode("code", true), MergeMode::Ask);
        let unknown = ProjectName::new("nowhere").unwrap();
        let facts = MergeFacts::of_spawn(&config, &unknown, "code", false);
        assert_eq!(facts.unnamed_mode(None), MergeMode::Ask, "no review");
        assert_eq!(
            facts.unnamed_mode(Some(Level::Strict)),
            MergeMode::Ask,
            "level 3"
        );
    }
}
