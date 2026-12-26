//! The epic runner (`docs/backlog.md`, section 13; `docs/decisions/2026-11-28-epic-runner.md`): after every queue pump it
//! starts the ready children of each epic in progress, re-plans an epic whose children are lost or all finished, and
//! blocks an epic that re-planned too often.
//!
//! Each start is a claim ([`Store::claim_epic_child`]), then the ordinary spawn, which links the child as it creates the
//! task; the pure decision is [`epic_step`]. The runner is best effort: an error is logged as [`EVENT_RUNNER_ERROR`]
//! and never fails the pump.

use anyhow::{Result, anyhow, bail};
use headwork_core::MergeMode;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, BlockReason, ChildBrief,
    EpicLimits, EpicStep, ItemKind, ItemStatus, ReplanBrief, ReplanTrigger, Target, TaskHolds,
    block_note_from_error, child_brief, child_refusal, child_slug, epic_step, replan_brief,
    replan_stuck_note, runner_brief,
};
use headwork_core::flags::review_from_number;
use headwork_core::user_go::GoRefusal;
use headwork_core::{
    Config, DecidedBy, EXPLORE_KIND, FlagDecision, Model, PermissionMode, ProjectName, TaskRequest,
};
use headwork_store::{
    BacklogFilter, BacklogMove, EpicClaim, ItemPlan, ItemShape, NewReplan, ReplanRow, Store, Task,
    TaskId,
};

use super::{DEFAULT_CHILD_KIND, epic_plan_file, free_slug, write_new};
use crate::ops::Env;
use crate::ops::backlog::{FailedAtLaunch, has_live_task, spawn_started};
use crate::ops::spawn::{Explored, Pumped, SpawnRequest};

/// The event of a runner step that failed (`error`, `epic` and `child` when they are known); the pump goes on.
///
/// The same error is not logged again until the epic has a pass without one ([`headwork_store::EVENT_EPIC_RUNNER_OK`]).
pub const EVENT_RUNNER_ERROR: &str = headwork_store::EVENT_EPIC_RUNNER_ERROR;

/// The event of a ready child the runner may not start (`item`, `epic`, `project`, `reason` from [`child_refusal`]),
/// once per child.
pub const EVENT_CHILD_SKIPPED: &str = headwork_store::EVENT_CHILD_SKIPPED;

/// The event of a pass that started nothing because `[watch] many_sessions` left no room (`reason`, `live`, `limit`).
pub const EVENT_HELD: &str = "epic-held";

/// Why a review planned for a child was chosen, in its spawn's flag decision.
const PLANNED_REVIEW: &str = "planned by the epic explorer";

/// Why a review level was chosen, in the spawn's flag decision, when the user set it before a "Start now".
const USER_PLANNED_REVIEW: &str = "set by the user before Start now";

/// Runs one pass over every epic in progress and returns the starts as queue lines. Does nothing unless the machine is
/// in `normal` mode; an error is logged as [`EVENT_RUNNER_ERROR`], never returned.
pub fn run(store: &mut Store, env: &Env<'_>) -> Vec<Pumped> {
    let mut out = Vec::new();
    match pass(store, env, &mut out) {
        Err(error) => log_error(store, env, None, None, &format!("{error:#}"), &mut false),
        Ok(()) => {
            if store.runner_failing(None).ok().flatten().is_some() {
                drop(store.append_event(
                    env.actor,
                    None,
                    None,
                    headwork_store::EVENT_EPIC_RUNNER_OK,
                    &serde_json::json!({ "epic": null }),
                ));
            }
        }
    }
    out
}

/// Logs `epic-runner-error` with the epic and the child it concerns, unless the same error was logged since the
/// epic's last error-free pass; sets `failed` either way.
fn log_error(
    store: &Store,
    env: &Env<'_>,
    epic: Option<i64>,
    child: Option<i64>,
    error: &str,
    failed: &mut bool,
) {
    *failed = true;
    let error = &block_note_from_error(error);
    if store
        .runner_error_logged(epic, child, error)
        .unwrap_or(false)
    {
        return;
    }
    drop(store.append_event(
        env.actor,
        None,
        None,
        EVENT_RUNNER_ERROR,
        &serde_json::json!({ "epic": epic, "child": child, "error": error }),
    ));
}

fn child_skip(config: &Config, project: &str, kind: Option<&str>) -> Option<String> {
    child_refusal(config, project, kind)
}

/// What one pass carries from epic to epic.
#[derive(Debug)]
struct Pass {
    room: Option<usize>,
    held_logged: bool,
    live: usize,
}

fn pass(store: &mut Store, env: &Env<'_>, out: &mut Vec<Pumped>) -> Result<()> {
    if !crate::ops::dispatch::may_dispatch(store)? {
        return Ok(());
    }
    let limit = env.config.watch.many_sessions;
    let live = store.live_session_pids()?.len();
    let mut state = Pass {
        room: (limit != 0).then(|| {
            usize::try_from(limit)
                .unwrap_or(usize::MAX)
                .saturating_sub(live)
        }),
        held_logged: false,
        live,
    };
    let mut epics: Vec<BacklogItem> = store
        .backlog_items(&BacklogFilter {
            statuses: vec![ItemStatus::InProgress],
            ..BacklogFilter::default()
        })?
        .into_iter()
        .filter(|item| item.kind == ItemKind::Epic)
        .collect();
    epics.sort_by_key(|item| item.id);
    for epic in &epics {
        let mut failed = false;
        if let Err(error) = run_epic(store, env, epic, &mut state, out, &mut failed) {
            log_error(
                store,
                env,
                Some(epic.id),
                None,
                &format!("{error:#}"),
                &mut failed,
            );
        }
        if !failed && store.runner_failing(Some(epic.id))?.is_some() {
            store.append_event(
                env.actor,
                None,
                None,
                headwork_store::EVENT_EPIC_RUNNER_OK,
                &serde_json::json!({ "epic": epic.id }),
            )?;
        }
    }
    Ok(())
}

fn run_epic(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    state: &mut Pass,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<()> {
    let config = env.config;
    reconcile(store, env, epic.id, failed)?;
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| config.project(&name));
    for _ in 0..2 {
        let facts = store.epic_facts(epic.id, |project, kind| child_skip(config, project, kind))?;
        let limits = EpicLimits {
            max_parallel: config.epics.max_parallel_for(project),
            max_replans: config.epics.max_replans,
            room: state.room,
        };
        match epic_step(&facts, &limits) {
            EpicStep::Hold => return Ok(()),
            EpicStep::ReplanRefused { reason } => {
                store.block_epic_replan_refused(epic.id, &replan_stuck_note(&reason), env.actor)?;
                return Ok(());
            }
            EpicStep::ReplanLost { child, note } => {
                store.block_epic_replan_lost(epic.id, child, &note, env.actor)?;
                return Ok(());
            }
            EpicStep::Churn { replans } => {
                store.block_epic_churn(epic.id, replans, env.actor)?;
                return Ok(());
            }
            EpicStep::Replan(trigger) => {
                if !add_replan(store, env, epic, &trigger)? {
                    return Ok(());
                }
            }
            EpicStep::Run {
                starts,
                skipped,
                held,
            } => {
                for (id, why) in skipped {
                    if let Err(error) = skip_once(store, env, epic.id, id, &why) {
                        let text = format!("{error:#}");
                        log_error(store, env, Some(epic.id), Some(id), &text, failed);
                    }
                }
                if held && !state.held_logged {
                    state.held_logged = true;
                    store.append_event(
                        env.actor,
                        None,
                        None,
                        EVENT_HELD,
                        &serde_json::json!({
                            "reason": "many-sessions",
                            "live": state.live,
                            "limit": config.watch.many_sessions,
                        }),
                    )?;
                }
                begin(store, env, epic, &starts, state, out, failed);
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Runs the planned `starts` of `epic`, in order, each while the pass has room.
fn begin(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    starts: &[i64],
    state: &mut Pass,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) {
    for &start in starts {
        match start_child(store, env, epic, start, out, failed) {
            Ok(held) => {
                if held && let Some(left) = state.room.as_mut() {
                    *left = left.saturating_sub(1);
                }
            }
            Err(error) => {
                let text = format!("{error:#}");
                log_error(store, env, Some(epic.id), Some(start), &text, failed);
            }
        }
    }
}

fn skip_once(store: &Store, env: &Env<'_>, epic: i64, id: i64, why: &str) -> Result<()> {
    if store.item_event_logged(EVENT_CHILD_SKIPPED, id)? {
        return Ok(());
    }
    let project = store.backlog_item(id)?.draft.project;
    store.append_event(
        env.actor,
        None,
        None,
        EVENT_CHILD_SKIPPED,
        &serde_json::json!({ "item": id, "epic": epic, "project": project, "reason": why }),
    )?;
    Ok(())
}

/// Adds the re-plan child for `trigger`; false when the store found an explore child already open.
fn add_replan(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    trigger: &ReplanTrigger,
) -> Result<bool> {
    let plan = epic_plan_file(env, epic);
    let brief = replan_brief(&ReplanBrief {
        epic: epic.id,
        epic_text: &epic.draft.text,
        project: &epic.draft.project,
        trigger,
        plan_path: &plan,
    });
    let draft = BacklogDraft {
        project: epic.draft.project.clone(),
        section: epic.draft.section.clone(),
        text: trigger.child_text(),
        notes: Vec::new(),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::Agent,
        added: Some(store.backlog_today()?),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    let shape = ItemShape {
        kind: None,
        parent: Some(epic.id),
        after: Vec::new(),
        installed: Vec::new(),
        plan: ItemPlan {
            loop_spec: None,
            brief: Some(brief),
            task_kind: Some(EXPLORE_KIND.to_owned()),
            model: None,
            review: None,
            merge: None,
            close: None,
            effort: None,
            migration: None,
            scene: None,
            keep: None,
        },
    };
    let causes: Vec<ReplanRow> = trigger
        .causes()
        .iter()
        .map(|cause| ReplanRow {
            item: cause.child,
            event: cause.event,
        })
        .collect();
    let added = store.add_epic_replan(
        &NewReplan {
            epic: epic.id,
            draft: &draft,
            shape: &shape,
            reason: &trigger.reason(),
            causes: &causes,
        },
        |project, kind| child_skip(env.config, project, kind),
        env.actor,
    )?;
    Ok(added.is_some())
}

/// Claims child `id` and spawns its task, linked to it as it is created. Returns whether a task now holds the child, which it
/// also does when another start of the child came first.
///
/// A spawn that is refused leaves no task, so the child is blocked `task_lost`; one whose task failed at launch had it blocked by
/// that task's end. The spawn error is logged with the child, and a block that fails is logged with it and left to
/// [`reconcile`].
fn start_child(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    id: i64,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    let item = store.backlog_item(id)?;
    if super::super::holds::item_held(store, env, &item)?.is_some() {
        return Ok(false);
    }
    let wip = super::super::kanban::wip(store)?;
    super::super::limits::note_room(store, &wip)?;
    if !wip.pull_allowed() {
        super::super::limits::note_full(store, env, &wip, "epic", id)?;
        return Ok(false);
    }
    let max_parallel = env.config.epics.max_parallel_for(
        ProjectName::new(item.draft.project.as_str())
            .ok()
            .and_then(|name| env.config.project(&name)),
    );
    let claim = store.claim_epic_child_within(
        id,
        max_parallel,
        env.actor,
        env.config.dispatch.max_in_progress_per_project,
    )?;
    let EpicClaim::Claimed(child) = claim else {
        return Ok(false);
    };
    let error = match spawn_child(store, env, epic, &child) {
        Ok(pumped) => {
            out.extend(pumped);
            return Ok(true);
        }
        Err(_) if has_live_task(store, id)? => return Ok(true),
        Err(error) => error,
    };
    let text = format!("spawn failed: {error:#}");
    log_error(store, env, Some(epic.id), Some(id), &text, failed);
    if let Some(failed) = error.downcast_ref::<FailedAtLaunch>() {
        out.extend(failed.pumped.iter().cloned());
    } else {
        let note = user_only_note(id, Some(&error)).unwrap_or_else(|| text.clone());
        if let Err(blocked) = lost(store, env, id, &note) {
            let text = format!("{blocked:#} (after the {text})");
            log_error(store, env, Some(epic.id), Some(id), &text, failed);
        }
    }
    Ok(false)
}

/// The note of a child whose spawn the user-only check refused: which item to fix and how, not the spawn's own hint.
pub(crate) fn user_only_note(id: i64, error: Option<&anyhow::Error>) -> Option<String> {
    match error?.downcast_ref::<GoRefusal>()? {
        GoRefusal::NotMainOnly { pattern, .. } => Some(format!(
            "#{id}'s brief names `{pattern}`, a user-only command; edit the brief (console backlog_edit) to forbid \
             (\"never run `{pattern}`\") or drop it, then unblock #{id}"
        )),
        GoRefusal::NotLeadAllowed(_) => None,
    }
}

/// Blocks a claimed child `task_lost` with `note` cut to one line the status tag can hold; the whole error is in the
/// `epic-runner-error` event.
fn lost(store: &mut Store, env: &Env<'_>, id: i64, note: &str) -> Result<()> {
    let note = block_note_from_error(note);
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::TaskLost,
            note: Some(note),
        },
        BacklogActor::Headwork,
        env.actor,
        true,
    );
    store.move_backlog_item(id, &block)?;
    Ok(())
}

/// The grace a claim gets before [`reconcile`] settles it: a spawn takes seconds, so a claim older than this was cut
/// off (a crash, a killed tick).
const CLAIM_GRACE_S: u32 = 600;

/// The note of a claim [`reconcile`] found with no task.
const NEVER_LINKED: &str = "claimed but never linked";

/// Blocks each child of `epic` the runner claimed over [`CLAIM_GRACE_S`] ago that no task holds `task_lost` as
/// [`NEVER_LINKED`]: the pump that claimed it was cut off before it created the task, which is linked from its first moment.
fn reconcile(store: &mut Store, env: &Env<'_>, epic: i64, failed: &mut bool) -> Result<()> {
    for id in store.stale_epic_claims(epic, CLAIM_GRACE_S)? {
        if let Err(error) = lost(store, env, id, NEVER_LINKED) {
            log_error(
                store,
                env,
                Some(epic),
                Some(id),
                &format!("{error:#}"),
                failed,
            );
        }
    }
    Ok(())
}

/// What a child's spawn needs: its task request (whose project and slug make the task's name), its brief, and whether
/// it explores.
#[derive(Debug)]
struct ChildSpawn {
    request: TaskRequest,
    brief: String,
    explore: bool,
}

fn spawn_child(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    child: &BacklogItem,
) -> Result<Vec<Pumped>> {
    let old = linked_task(store, child)?;
    let prepared = prepare(store, env, epic, child, old.as_ref())?;
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming)?;
    let stem = format!("{}-{}", prepared.request.project, prepared.request.slug);
    let file = write_new(&incoming, &stem, &prepared.brief)?;
    let request = SpawnRequest {
        holds: TaskHolds::default(),
        request: prepared.request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        epic: prepared.explore.then_some(Explored::Epic(epic.id)),
    };
    let start = BacklogMove::new(Target::InProgress, BacklogActor::Headwork, env.actor, true);
    let spawned = spawn_started(store, env, &request, child.id, start);
    std::fs::remove_file(&file).ok();
    Ok(spawned?.pumped)
}

/// A child's spawn made again after its task was lost: the request and brief of its first spawn, and the epic when it
/// explores.
#[derive(Debug)]
pub(crate) struct ChildRespawn {
    /// What the task is; its slug is free.
    pub(crate) request: TaskRequest,
    /// The brief, before anything about the lost task is added.
    pub(crate) brief: String,
    /// The epic an explore child's task is spun up for.
    pub(crate) epic: Option<i64>,
}

/// The spawn of epic child `child` again, from what its epic planned for it.
///
/// # Errors
///
/// Fails when the child is in no epic, or [`prepare`] refuses it (a kind the project runs only in its main checkout, an
/// unknown project, a bad planned model or review level).
pub(crate) fn respawn_request(
    store: &Store,
    env: &Env<'_>,
    child: &BacklogItem,
    old: Option<&Task>,
) -> Result<ChildRespawn> {
    let parent = child
        .parent
        .ok_or_else(|| anyhow!("#{} is in no epic", child.id))?;
    let epic = store.backlog_item(parent)?;
    let prepared = prepare(store, env, &epic, child, old)?;
    Ok(ChildRespawn {
        request: prepared.request,
        brief: prepared.brief,
        epic: prepared.explore.then_some(epic.id),
    })
}

/// What a planned request falls back to where the plan says nothing.
#[derive(Debug, Clone)]
pub(crate) struct PlannedDefaults<'a> {
    /// The task kind.
    pub(crate) kind: &'a str,
    /// The model.
    pub(crate) model: Option<Model>,
    /// Whether the task runs in the main checkout.
    pub(crate) in_main: bool,
    /// The merge mode a replaced task had when the user chose it, kept over the plan's and the table's default.
    pub(crate) merge: Option<MergeMode>,
    /// The backlog item the task starts from, named in a `flags-refused` event.
    pub(crate) item: i64,
    /// Who the flag decision of a planned review is recorded as: the user for a start of the user's own flags.
    pub(crate) decided_by: DecidedBy,
}

/// `plan` for a task that replaces `old`: a standing session `old` was never released from stays one, with its close mode,
/// whether it got `keep` from the plan or on the live task.
pub(crate) fn with_old_keep(plan: &ItemPlan, old: Option<&Task>) -> ItemPlan {
    let mut plan = plan.clone();
    if let Some(old) = old.filter(|task| task.keep) {
        plan.keep = Some(true);
        plan.close = Some(old.close);
    }
    plan
}

/// The request for a task of a backlog item from its stored plan: the planned kind, model, review level, close mode,
/// effort and merge mode over `defaults`, the flag table (`flags::defaults`) for every flag left, the flag decision of a
/// planned review, and a free slug starting with `slug_base`.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, the planned model or review level does not parse, or no slug is free.
pub(crate) fn planned_request(
    store: &Store,
    env: &Env<'_>,
    project: &str,
    plan: &ItemPlan,
    defaults: &PlannedDefaults<'_>,
    slug_base: &str,
) -> Result<TaskRequest> {
    let project = ProjectName::new(project.to_owned())
        .ok()
        .filter(|project| env.config.project(project).is_some())
        .ok_or_else(|| anyhow!("`{project}` is not a project headwork runs"))?;
    let kind = plan
        .task_kind
        .clone()
        .unwrap_or_else(|| defaults.kind.to_owned());
    let planned_model = plan
        .model
        .as_deref()
        .map(|text| {
            text.parse::<Model>()
                .map_err(|error| anyhow!("the planned model: {error}"))
        })
        .transpose()?;
    let planned_review = plan
        .review
        .map(review_from_number)
        .transpose()
        .map_err(|level| anyhow!("the planned review level {level} is not 0 to 3"))?;
    let slug = free_slug(store, &project, slug_base)?;
    let facts = super::super::flags::table_facts(env.config, &project, &kind);
    let table = headwork_core::flags::defaults(&kind, planned_review, &facts);
    let planned_reason = match defaults.decided_by {
        DecidedBy::User => USER_PLANNED_REVIEW,
        DecidedBy::Judged => PLANNED_REVIEW,
    };
    let decision = match (plan.review, table.review) {
        (Some(_), _) => Some((defaults.decided_by, planned_reason)),
        (None, Some(_)) => Some((DecidedBy::Judged, headwork_core::flags::TABLE_REASON)),
        (None, None) => None,
    }
    .map(|(decided_by, reason)| FlagDecision {
        decided_by,
        reason: reason.to_owned(),
    });
    let (merge, refused) = facts.merge.planned_merge(defaults.merge, plan.merge);
    if let Some(refusal) = refused {
        store.append_event(
            env.actor,
            None,
            None,
            headwork_store::EVENT_FLAGS_REFUSED,
            &serde_json::json!({
                "item": defaults.item,
                "words": "merge auto",
                "from": if defaults.merge.is_some() { "kept" } else { "plan" },
                "reason": refusal.to_string(),
            }),
        )?;
    }
    let close = plan.close.unwrap_or(table.close);
    let keep = plan.keep.unwrap_or(false) || plan.loop_spec.is_some();
    if keep && close == headwork_core::CloseMode::Silent {
        return Err(super::super::refusal::Refusal::bad_input(
            "keep is refused with close `silent`: a standing session never closes silently; plan `close` confirm or auto",
        )
        .into());
    }
    Ok(TaskRequest {
        project,
        slug,
        close,
        kind,
        model: Some(planned_model.or(defaults.model).unwrap_or(table.model)),
        effort: plan.effort.or(table.effort),
        in_main: defaults.in_main,
        keep,
        review: table.review,
        decision,
        merge,
    })
}

/// The task already linked to `item`, the one a new spawn replaces.
fn linked_task(store: &Store, item: &BacklogItem) -> Result<Option<Task>> {
    Ok(item
        .task
        .as_ref()
        .map(|task| store.task(TaskId(task.id)))
        .transpose()?)
}

/// The spawn of claimed child `child`: its request, brief and whether it explores.
///
/// The task never runs in the main checkout (`in_main: false`): [`child_skip`] refuses every kind main-only in the
/// child's project before the claim, and this checks it again first.
fn prepare(
    store: &Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    child: &BacklogItem,
    old: Option<&Task>,
) -> Result<ChildSpawn> {
    let plan = store.backlog_plan(child.id)?;
    if let Some(why) = child_skip(env.config, &child.draft.project, plan.task_kind.as_deref()) {
        bail!("the runner does not start #{}: {why}", child.id);
    }
    let defaults = PlannedDefaults {
        kind: DEFAULT_CHILD_KIND,
        model: None,
        in_main: false,
        merge: None,
        item: child.id,
        decided_by: DecidedBy::Judged,
    };
    let slug_base = child_slug(
        epic.id,
        child.id,
        &child.title,
        &child.draft.text,
        &child.draft.project,
    );
    let request = planned_request(
        store,
        env,
        &child.draft.project,
        &with_old_keep(&plan, old),
        &defaults,
        &slug_base,
    )?;
    let explore = request.kind == EXPLORE_KIND;
    let project = request.project.clone();
    let brief = plan
        .brief
        .filter(|brief| !brief.trim().is_empty())
        .unwrap_or_else(|| {
            child_brief(&ChildBrief {
                id: child.id,
                text: &child.draft.text,
                notes: &child.draft.notes,
                epic: epic.id,
                epic_text: &epic.draft.text,
                project: project.as_str(),
            })
        });
    let plan = if explore {
        Some(epic_plan_file(env, epic))
    } else {
        None
    };
    let brief = runner_brief(&brief, plan.as_deref());
    Ok(ChildSpawn {
        request,
        brief,
        explore,
    })
}
