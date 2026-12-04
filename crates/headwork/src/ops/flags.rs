//! The flags of a spawn (`close`, `review`, who chose them and why), checked the same way for the CLI and the MCP tools.

use std::path::Path;

use anyhow::{Result, anyhow};
use headwork_core::config::DEFAULT_FLOW;
use headwork_core::config::Delivery;
use headwork_core::flags::{check_decision, planned_review, review_from_number, strict_guarded};
use headwork_core::lifecycle::MergePolicy;
use headwork_core::review::Level;
use headwork_core::vocabulary::RuleId;
use headwork_core::{
    Actor, CloseMode, Config, DecidedBy, FlagDecision, MergeMode, MergeRefusal, PlanMoment,
    PlannedReview, ProjectName, TableFacts,
};
use headwork_store::{EVENT_ALLOW_ASK, ReviewError, Store, Task};

pub use headwork_core::flags::MergeFacts;

/// The merge facts of a start of `kind` in `project` with or without allow-asks.
///
/// A project the config does not know delivers, is not guarded and has no `done_check`. Reviews run where leads and
/// reviews are enabled; a part's caller clears `reviews_run`, since a part's planned review never starts.
#[must_use]
pub fn merge_facts(
    config: &Config,
    project: &ProjectName,
    kind: &str,
    allow_asks: bool,
) -> MergeFacts {
    MergeFacts {
        policy: project_policy(config, project),
        allow_asks,
        strict_guarded: project_strict_guarded(config, project),
        done_check: config.project(project).is_some_and(|project| {
            project
                .done_check
                .as_ref()
                .is_some_and(|check| check.kinds.iter().any(|checked| checked == kind))
        }),
        reviews_run: config.leads.enabled && config.reviews.enabled,
    }
}

/// What the flag table reads for a start of `kind` in `project` (`flags::defaults`).
#[must_use]
pub fn table_facts<'c>(
    config: &'c Config,
    project: &ProjectName,
    kind: &str,
    allow_asks: bool,
) -> TableFacts<'c> {
    TableFacts {
        models: &config.models,
        allowed: config
            .project(project)
            .and_then(|project| project.models.as_ref())
            .map_or(config.models.allowed.as_slice(), |models| {
                models.allowed.as_slice()
            }),
        main_only: config
            .project(project)
            .is_some_and(|project| project.is_main_only(kind)),
        merge: merge_facts(config, project, kind, allow_asks),
    }
}

/// Whether level-3 work of the project named `project` may merge unasked (`merge-auto-deletes` enforced, `deliver = "pr"`); a name that is
/// not a project is not.
#[must_use]
pub fn named_project_strict_guarded(config: &Config, project: &str) -> bool {
    ProjectName::new(project.to_owned())
        .is_ok_and(|project| project_strict_guarded(config, &project))
}

/// Whether level-3 work of `project` may merge unasked: `merge-auto-deletes` is enforced and the project delivers with
/// the pull request flow, whose `gh pr merge` the guard sees; a project the config does not know is not.
fn project_strict_guarded(config: &Config, project: &ProjectName) -> bool {
    strict_guarded(
        config.hooks.enforces(RuleId::MergeAutoDeletes),
        config
            .project(project)
            .is_some_and(|project| project.deliver == Delivery::Pr),
    )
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
    let allow_asks = store
        .seconds_since_event(task.id, EVENT_ALLOW_ASK)?
        .is_some();
    let facts = merge_facts(config, task.project(), &task.kind, allow_asks);
    Ok(facts.refusal(mode, review))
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
        Some(word) => Some(
            word.parse::<DecidedBy>()
                .map_err(|error| anyhow!("`decided_by`: {error}"))?,
        ),
        None => None,
    };
    let decision = check_decision(
        close.is_some() || review.is_some() || merge.is_some(),
        decided_by,
        reason,
    )?;
    let merge = merge.unwrap_or_else(|| facts.unnamed_mode(planned));
    if let Some(refusal) = facts.refusal(merge, planned) {
        return Err(refusal.into());
    }
    Ok(SpawnFlags {
        merge,
        close: close.unwrap_or_else(|| headwork_core::flags::default_close(kind)),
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
        done_check: false,
        reviews_run: true,
        strict_guarded: false,
    };
    const WITH_ASKS: MergeFacts = MergeFacts {
        policy: MergePolicy::Deliver,
        allow_asks: true,
        done_check: false,
        reviews_run: true,
        strict_guarded: false,
    };
    const HUMAN: MergeFacts = MergeFacts {
        policy: MergePolicy::Human,
        allow_asks: false,
        done_check: false,
        reviews_run: true,
        strict_guarded: false,
    };
    const GUARDED: MergeFacts = MergeFacts {
        strict_guarded: true,
        ..PLAIN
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
        assert!(
            resolve("task", None, Some(3), auto, PLAIN, user, None).is_err(),
            "level 3 without the enforced deletion guard keeps the ask"
        );
        assert_eq!(
            resolve("task", None, Some(3), auto, GUARDED, user, None)
                .unwrap()
                .merge,
            MergeMode::Auto,
            "guarded level 3 may merge itself"
        );
        let guarded_with_asks = MergeFacts {
            allow_asks: true,
            ..GUARDED
        };
        assert!(resolve("task", None, Some(3), auto, guarded_with_asks, user, None).is_err());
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
    fn an_unnamed_merge_takes_the_flag_table_s_auto_only_where_it_may_stand() {
        let auto = PLAIN;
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
                    strict_guarded: true,
                    ..auto
                },
                Some(3)
            ),
            MergeMode::Ask,
            "a default never makes level-3 work auto"
        );
        assert_eq!(
            merge(
                MergeFacts {
                    done_check: true,
                    ..auto
                },
                Some(2)
            ),
            MergeMode::Ask,
            "a done_check kind keeps the ask"
        );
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
    fn a_planned_merge_yields_to_the_kept_mode_and_reports_a_refusal() {
        use MergeMode::{Ask, Auto};
        let standard = Some(Level::Standard);
        assert_eq!(
            PLAIN.planned_merge(Some(Ask), Some(Auto), standard),
            (Ask, None),
            "a respawn keeps the user's `merge ask` over the plan"
        );
        assert_eq!(
            PLAIN.planned_merge(None, Some(Auto), standard),
            (Auto, None),
            "the plan beats the default"
        );
        assert_eq!(
            PLAIN.planned_merge(None, Some(Auto), Some(Level::Strict)),
            (Ask, Some(MergeRefusal::LevelThree)),
            "a dropped planned mode carries its refusal"
        );
        assert_eq!(
            GUARDED.planned_merge(None, Some(Auto), Some(Level::Strict)),
            (Auto, None),
            "guarded level 3 keeps the planned auto"
        );
        assert_eq!(
            PLAIN.planned_merge(None, None, standard),
            (Auto, None),
            "nothing named: the flag table's auto at level 2, nothing refused"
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
        let video = merge_facts(&checked, &project, "video", false);
        assert!(video.done_check, "a done_check kind");
        assert_eq!(
            video.unnamed_mode(Some(Level::Light)),
            MergeMode::Ask,
            "a done_check kind keeps the ask"
        );
        assert!(
            !merge_facts(&checked, &project, "scene", false).done_check,
            "a kind the check does not list"
        );
        let mut off = checked;
        off.reviews.enabled = false;
        let scene = merge_facts(&off, &project, "scene", false);
        assert!(!scene.reviews_run, "reviews disabled");
        assert_eq!(
            scene.unnamed_mode(Some(Level::Light)),
            MergeMode::Ask,
            "a review that cannot start vets nothing"
        );
    }

    #[test]
    fn of_spawn_reads_strict_guarded_from_the_rule_and_the_delivery() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let text = std::fs::read_to_string(fixture).unwrap();
        let config = Config::parse(&text, "test").unwrap();
        let project = ProjectName::new("me-sim").unwrap();
        let unknown = ProjectName::new("nowhere").unwrap();
        let facts = merge_facts(&config, &unknown, "task", false);
        assert_eq!(facts.unnamed_mode(None), MergeMode::Ask, "no review");
        assert!(!facts.strict_guarded, "an unknown project is not guarded");
        assert!(
            !merge_facts(&config, &project, "task", false).strict_guarded,
            "a shadow rule and a delivery script guard nothing"
        );
        let enforced = Config::parse(
            &text.replacen(
                "[machine]",
                "[hooks]
enforce_rules = [\"merge-auto-deletes\"]

[machine]",
                1,
            ),
            "test",
        )
        .unwrap();
        assert!(
            !merge_facts(&enforced, &project, "task", false).strict_guarded,
            "me-sim merges inside scripts/ship.sh"
        );
        let pr_project = ProjectName::new("work-service").unwrap();
        assert!(
            merge_facts(&enforced, &pr_project, "task", false).strict_guarded,
            "enforced and delivered by the pull request flow"
        );
        assert!(
            !merge_facts(&config, &pr_project, "task", false).strict_guarded,
            "the pull request flow alone is not enough"
        );
    }
}
