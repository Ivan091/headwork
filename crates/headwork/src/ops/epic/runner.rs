//! The epic runner (`docs/backlog.md`, section 13; `docs/decisions/2026-11-28-epic-runner.md`): after every queue pump it
//! starts the ready children of each epic in progress, re-plans an epic whose children are lost or all finished, and
//! blocks an epic that re-planned too often.
//!
//! Each start is a claim ([`Store::claim_epic_child`]), the ordinary [`spawn`], then the link; the pure decision is
//! [`epic_step`]. The runner is best effort: an error is logged as [`EVENT_RUNNER_ERROR`] and never fails the pump.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use headwork_adapters::branches::SyncedBranch;
use headwork_adapters::git::{GitHost, PrState};
use headwork_core::MergeMode;
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, BlockReason,
    BranchProgress, ChildBrief, ChildDep, EpicFacts, EpicLimits, EpicStep,
    INTEGRATION_REVIEW_REASON, IntegrationFacts, IntegrationStartFacts, ItemKind, ItemStatus,
    MoveVia, PrLookup, ReplanBrief, ReplanTrigger, Start, Target, TaskHolds, becomes_integration,
    block_note_from_error, branch_section, child_brief, child_refusal, child_slug,
    epic_branch_name, epic_step, integration_start_hold, replan_brief, replan_stuck_note,
    runner_brief, waits_reason,
};
use headwork_core::flags::review_from_number;
use headwork_core::{
    Config, DecidedBy, EXPLORE_KIND, FlagDecision, MachineMode, Model, PermissionMode, ProjectName,
    TaskRequest, TaskState, takes_integration,
};
use headwork_store::{
    BacklogFilter, BacklogMove, EpicBranch, EpicClaim, ItemPlan, ItemShape, NewReplan, ReplanRow,
    Store, Task, TaskId,
};

use super::{DEFAULT_CHILD_KIND, epic_plan_file, free_slug, write_new};
use crate::ops::Env;
use crate::ops::refusal::Refusal;
use crate::ops::spawn::{Explored, PartBase, Pumped, SpawnRequest, spawn_on_item};

/// The event of a runner step that failed (`error`, `epic` and `child` when they are known); the pump goes on.
///
/// The same error is not logged again until the epic has a pass without one ([`headwork_store::EVENT_EPIC_RUNNER_OK`]).
pub const EVENT_RUNNER_ERROR: &str = headwork_store::EVENT_EPIC_RUNNER_ERROR;

/// The event of a ready child the runner may not start (`item`, `epic`, `project`, `reason` from [`child_refusal`]),
/// once per child.
pub const EVENT_CHILD_SKIPPED: &str = headwork_store::EVENT_CHILD_SKIPPED;

/// The event of a pass that started nothing because `[watch] many_sessions` left no room (`reason`, `live`, `limit`).
pub const EVENT_HELD: &str = "epic-held";

/// The event of an epic branch that took the default branch before the parts with a done dependency outside the epic started
/// (`epic`, `children`, `branch`, `default`, `head`).
pub const EVENT_BRANCH_SYNCED: &str = "epic-branch-synced";

/// Why a review planned for a child was chosen, in its spawn's flag decision.
const PLANNED_REVIEW: &str = "planned by the epic explorer";

/// Why a review level was chosen, in the spawn's flag decision, when the user set it before a "Start now".
const USER_PLANNED_REVIEW: &str = "set by the user before Start now";

/// Runs one pass over every epic in progress and returns the starts as queue lines. Does nothing unless the machine is
/// in `normal` mode; an error is logged as [`EVENT_RUNNER_ERROR`], never returned.
pub fn run(store: &mut Store, env: &Env<'_>, git: &dyn GitHost) -> Vec<Pumped> {
    let mut out = Vec::new();
    match pass(store, env, git, &mut out) {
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

fn pass(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, out: &mut Vec<Pumped>) -> Result<()> {
    if store.machine_mode()? != MachineMode::Normal {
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
        if let Err(error) = run_epic(store, env, git, epic, &mut state, out, &mut failed) {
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
    git: &dyn GitHost,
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
    let integration = is_integration(store, env, epic)?;
    for _ in 0..2 {
        let facts = store.epic_facts(epic.id, integration, |project, kind| {
            child_skip(config, project, kind)
        })?;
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
            EpicStep::Churn { replans } => {
                store.block_epic_churn(epic.id, replans, env.actor)?;
                return Ok(());
            }
            EpicStep::Replan(trigger) => {
                if !add_replan(store, env, epic, &trigger)? {
                    return Ok(());
                }
            }
            EpicStep::Finish => {
                finish_integrated(store, env, epic)?;
                return Ok(());
            }
            EpicStep::Run {
                starts,
                skipped,
                held,
            } => {
                for (id, why) in skipped {
                    skip_once(store, env, epic.id, id, &why)?;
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
                let integration_starts = integration.then_some(&facts);
                begin(
                    store,
                    env,
                    (epic, integration_starts, git),
                    starts,
                    state,
                    out,
                    failed,
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Runs the planned `starts` of `epic`: for an integration epic (`facts` given) first its branch, then the one sync the starts
/// that need it share, then each start the sync did not hold back.
fn begin(
    store: &mut Store,
    env: &Env<'_>,
    (epic, integration, git): (&BacklogItem, Option<&EpicFacts>, &dyn GitHost),
    starts: Vec<Start>,
    state: &mut Pass,
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<()> {
    let mut dropped = Vec::new();
    if let Some(facts) = integration {
        let parts = starts.iter().any(|start| {
            facts
                .children
                .iter()
                .any(|child| child.id == start.child && !child.explore && !child.foreign)
        });
        if parts {
            ensure_epic_branch(store, env, epic)?;
        }
        let needing = needing_sync(facts, &starts);
        if !needing.is_empty() {
            dropped = sync_epic_branch(store, env, epic, &needing, failed);
        }
    }
    for start in starts
        .into_iter()
        .filter(|start| !dropped.contains(&start.child))
    {
        let held = start_child(
            store,
            env,
            git,
            epic,
            (start.child, start.early_on),
            out,
            failed,
        )?;
        if held && let Some(left) = state.room.as_mut() {
            *left = left.saturating_sub(1);
        }
    }
    Ok(())
}

/// The note an integration epic is finished with once its integration child merged.
const MERGED_NOTE: &str = "merged into master";

/// Finishes integration epic `epic` (done, [`MERGED_NOTE`]) as headwork: its integration child is done and no other
/// child is open, so it is merged into the default branch.
fn finish_integrated(store: &mut Store, env: &Env<'_>, epic: &BacklogItem) -> Result<()> {
    let finish = BacklogMove::new(Target::Done, BacklogActor::Headwork, env.actor, true)
        .with_reason(Some(MERGED_NOTE));
    store.move_backlog_item(epic.id, &finish)?;
    Ok(())
}

/// Makes sure integration epic `epic` has its branch: when none is recorded, `origin/<epic branch>` is created from the
/// default branch (fetched first) and recorded. Nothing is forced and an existing remote branch is left alone.
///
/// # Errors
///
/// Fails when the project is not one headwork runs, or the fetch, the default branch lookup, the push or the store fails.
pub(crate) fn ensure_epic_branch(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
) -> Result<EpicBranch> {
    if let Some(row) = store.epic_branch(epic.id)? {
        return with_integration_child(store, env, epic, row);
    }
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name))
        .ok_or_else(|| anyhow!("`{}` is not a project headwork runs", epic.draft.project))?;
    let name = epic_branch_name(epic.id, &epic.draft.text);
    env.project_worktrees(project)
        .ensure_remote_branch(&name)
        .with_context(|| {
            format!(
                "creating the integration branch `{name}` of epic #{}",
                epic.id
            )
        })?;
    let row = store.record_epic_branch(epic.id, &epic.draft.project, &name)?;
    with_integration_child(store, env, epic, row)
}

/// Gives `row`, the branch of integration epic `epic`, its integration child when it has none: for the epic's first part
/// start, and for an epic whose branch was made before the child existed from the start. Returns the row as it stands then.
fn with_integration_child(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    row: EpicBranch,
) -> Result<EpicBranch> {
    if row.integration_item.is_some() {
        return Ok(row);
    }
    let Some(child) = super::add_early_integration_child(store, env, epic, &row)? else {
        return Ok(row);
    };
    Ok(EpicBranch {
        integration_item: Some(child.id),
        ..row
    })
}

/// Why the integration child `item` of `epic` may not start now, when it may not: another integrator works on the epic's
/// branch, or nobody can tell ([`integration_start_hold`]). The live tasks come from the store. The pull request is looked
/// for with `gh` ([`epic_branch_pr`]) in the project's main checkout, only when no task is live; a `gh` that cannot answer
/// holds the start, unless the project's `origin` is not on GitHub.
///
/// # Errors
///
/// Fails on a store error.
pub(crate) fn integration_hold(
    store: &Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    epic: &BacklogItem,
    item: i64,
) -> Result<Option<String>> {
    let Some(row) = store.epic_branch(epic.id)? else {
        return Ok(None);
    };
    if row.integration_item != Some(item) {
        return Ok(None);
    }
    let live_tasks = store.live_tasks_on_epic(epic.id, &row.branch)?;
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name));
    let pr = match project {
        Some(project) if live_tasks.is_empty() => {
            let origin = env.project_worktrees(project).origin_url().ok();
            epic_branch_pr(
                git,
                &env.home.expand(&project.main),
                origin.as_deref(),
                &row.branch,
            )
        }
        _ => PrLookup::Skipped,
    };
    Ok(integration_start_hold(&IntegrationStartFacts {
        branch: row.branch,
        live_tasks,
        pr,
    }))
}

/// What `host` says of the pull request from `branch`, looked up in the checkout `main`, whose `origin` is `origin_url`:
/// [`PrLookup::Skipped`] when the project has no `origin` or it is not on GitHub ([`GitHost::serves_origin`]), so there is no
/// host to ask; else [`PrLookup::Open`] for an open pull request, [`PrLookup::NoPr`] for none or a closed or merged one,
/// and [`PrLookup::Failed`] when the host cannot answer.
pub(crate) fn epic_branch_pr(
    host: &dyn GitHost,
    main: &Path,
    origin_url: Option<&str>,
    branch: &str,
) -> PrLookup {
    if !origin_url.is_some_and(|url| host.serves_origin(url)) {
        return PrLookup::Skipped;
    }
    match host.pr_for_branch(main, branch) {
        Ok(Some(pr)) if pr.state == PrState::Open => PrLookup::Open(pr.url),
        Ok(_) => PrLookup::NoPr,
        Err(error) => PrLookup::Failed(error.to_string()),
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
        plan: ItemPlan {
            brief: Some(brief),
            task_kind: Some(EXPLORE_KIND.to_owned()),
            model: None,
            review: None,
            merge: None,
            close: None,
            effort: None,
            migration: None,
            scene: None,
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

/// A spawn of a child that did not come back with its task.
#[derive(Debug)]
struct SpawnFailure {
    /// `<project>/<slug>` once the runner chose the task's name: a task row of that name may exist.
    name: Option<String>,
    /// What failed.
    error: anyhow::Error,
}

/// Claims child `id`, spawns its task and links it. Returns whether a task now holds the child.
///
/// A spawn can fail after its task row exists, at any later step of `spawn_shaped`. The child is linked to that task only
/// when the task is whole ([`whole`]: its brief file written and, for an explore task, its epic recorded), so the
/// task's lifecycle settles it; a half-made task is dropped through the store's own transition, so it never starts,
/// and the child is blocked `task_lost`, as with no row or a task already over. The spawn error is logged with the
/// child either way, and a link or block that fails is logged with it and left to [`reconcile`].
fn start_child(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    epic: &BacklogItem,
    (id, early_on): (i64, Option<(i64, String)>),
    out: &mut Vec<Pumped>,
    failed: &mut bool,
) -> Result<bool> {
    if let Some(why) = integration_hold(store, env, git, epic, id)? {
        skip_once(store, env, epic.id, id, &why)?;
        return Ok(false);
    }
    let item = store.backlog_item(id)?;
    if super::super::holds::item_held(store, env, &item)?.is_some() {
        return Ok(false);
    }
    let max_parallel = env.config.epics.max_parallel_for(
        ProjectName::new(item.draft.project.as_str())
            .ok()
            .and_then(|name| env.config.project(&name)),
    );
    let claim = match &early_on {
        None => store.claim_epic_child(id, max_parallel, env.actor)?,
        Some((dep, _)) => store.claim_epic_child_early(id, *dep, max_parallel, env.actor)?,
    };
    let via = if early_on.is_some() {
        MoveVia::EarlyStart
    } else {
        MoveVia::Plain
    };
    let EpicClaim::Claimed(child) = claim else {
        return Ok(false);
    };
    let held = match spawn_child(store, env, epic, &child, early_on.as_ref()) {
        Ok((task, pumped)) => {
            out.extend(pumped);
            settle(store, env, (epic.id, id, via), Some(task), None, failed)
        }
        Err(failure) => {
            let found = failure
                .name
                .as_deref()
                .and_then(|name| store.find_task(name).ok().flatten());
            let task = match found {
                Some(task) if !is_over(task.state) && !whole(&task) => {
                    if let Err(error) = store.drop_task(task.id, env.actor) {
                        log_error(
                            store,
                            env,
                            Some(epic.id),
                            Some(id),
                            &format!("dropping the half-made task {}: {error}", task.name),
                            failed,
                        );
                    }
                    None
                }
                other => other,
            };
            settle(
                store,
                env,
                (epic.id, id, via),
                task,
                Some(&failure.error),
                failed,
            )
        }
    };
    Ok(held)
}

/// The note of a child whose epic branch could not take the default branch.
fn sync_conflict_note(default: &str) -> String {
    format!("epic branch could not take {default}: merge conflict")
}

/// The planned plain starts of a part that needs the epic branch to take the default branch first: a child that is not
/// `explore` with a done dependency outside the epic that reached the default branch ([`ChildDep::reached_default`]).
fn needing_sync(facts: &EpicFacts, starts: &[Start]) -> Vec<i64> {
    starts
        .iter()
        .filter(|start| start.early_on.is_none())
        .filter(|start| facts.integration_item != Some(start.child))
        .filter_map(|start| facts.children.iter().find(|child| child.id == start.child))
        .filter(|child| {
            !child.explore && !child.foreign && child.deps.iter().any(ChildDep::reached_default)
        })
        .map(|child| child.id)
        .collect()
}

/// Before the parts `needing` of integration epic `epic` start, once for the epic: merges `origin/<default branch>` into
/// `origin/<epic branch>` unless it is an ancestor already, pushes it (never forced) and logs `epic-branch-synced`. Returns
/// the children that may not start in this pass, all of `needing` when the sync did not happen.
///
/// An error of any step (the project, the fetch, a git step, the push) never propagates: it is logged as
/// `epic-runner-error` with the epic and no child, once until the epic has a pass without one, and the pass goes on with
/// the starts that need no sync. A merge conflict blocks each child `decision` ([`MoveVia::EpicSync`]); the epic branch is
/// unchanged, a block that is refused or fails is logged with the child, and the child is tried again in the next pass.
fn sync_epic_branch(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    needing: &[i64],
    failed: &mut bool,
) -> Vec<i64> {
    match try_sync(store, env, epic, needing) {
        Ok(Some(default)) => {
            for &id in needing {
                block_on_conflict(store, env, epic.id, id, &default, failed);
            }
            needing.to_vec()
        }
        Ok(None) => Vec::new(),
        Err(error) => {
            log_error(
                store,
                env,
                Some(epic.id),
                None,
                &format!("{error:#}"),
                failed,
            );
            needing.to_vec()
        }
    }
}

/// Runs the sync of `epic`'s branch; returns the default branch's name when the merge conflicted, else `None`.
fn try_sync(
    store: &Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    needing: &[i64],
) -> Result<Option<String>> {
    let row = store
        .epic_branch(epic.id)?
        .ok_or_else(|| anyhow!("epic #{} has no integration branch", epic.id))?;
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name))
        .ok_or_else(|| anyhow!("`{}` is not a project headwork runs", epic.draft.project))?;
    let worktrees = env.project_worktrees(project);
    let scratch = env.project_worktree_dir(project, &format!("epic-sync-{}", epic.id))?;
    let default = worktrees.default_branch()?;
    let synced = worktrees
        .sync_branch_with_default(&row.branch, &default, &scratch)
        .with_context(|| {
            format!(
                "merging origin/{default} into the integration branch `{}` of epic #{}",
                row.branch, epic.id
            )
        })?;
    match synced {
        SyncedBranch::Current => Ok(None),
        SyncedBranch::Merged(head) => {
            store.append_event(
                env.actor,
                None,
                None,
                EVENT_BRANCH_SYNCED,
                &serde_json::json!({
                    "epic": epic.id,
                    "children": needing,
                    "branch": row.branch,
                    "default": default,
                    "head": head,
                }),
            )?;
            Ok(None)
        }
        SyncedBranch::Conflict => Ok(Some(default)),
    }
}

/// Blocks child `id` `decision` because its epic branch could not take `default`; a refused or failed block is logged with
/// the child and left for the next pass.
fn block_on_conflict(
    store: &mut Store,
    env: &Env<'_>,
    epic: i64,
    id: i64,
    default: &str,
    failed: &mut bool,
) {
    let block = BacklogMove::new(
        Target::Blocked {
            reason: BlockReason::Decision,
            note: Some(sync_conflict_note(default)),
        },
        BacklogActor::Headwork,
        env.actor,
        true,
    )
    .with_via(MoveVia::EpicSync);
    match store.move_backlog_item(id, &block) {
        Ok(_) => {}
        Err(error) => log_error(
            store,
            env,
            Some(epic),
            Some(id),
            &format!("blocking #{id} on the sync conflict failed: {error}"),
            failed,
        ),
    }
}

/// Whether a task a failed spawn left is whole enough to run: its brief file exists and, for an explore task, its epic
/// is recorded (without it the explorer has no `plan_*` tools).
fn whole(task: &Task) -> bool {
    Path::new(&task.brief_path).is_file() && (task.kind != EXPLORE_KIND || task.epic.is_some())
}

const fn is_over(state: TaskState) -> bool {
    matches!(
        state,
        TaskState::Closed | TaskState::Dropped | TaskState::Failed
    )
}

/// Links claimed child `id` to `task` while it is live, else blocks it `task_lost`; logs `spawn_error` and any failure
/// of the move with the child. Returns whether a task holds the child.
fn settle(
    store: &mut Store,
    env: &Env<'_>,
    (epic, id, via): (i64, i64, MoveVia),
    task: Option<Task>,
    spawn_error: Option<&anyhow::Error>,
    failed: &mut bool,
) -> bool {
    let spawn_text = spawn_error.map(|error| format!("{error:#}"));
    if let Some(text) = &spawn_text {
        log_error(
            store,
            env,
            Some(epic),
            Some(id),
            &format!("spawn failed: {text}"),
            failed,
        );
    }
    let (moved, held) = match task {
        Some(task) if !is_over(task.state) => (link(store, env, id, (task.id, via)), true),
        Some(task) => (
            lost(
                store,
                env,
                id,
                Some(task.id),
                &format!("task {} failed to start", task.name),
            ),
            false,
        ),
        None => (
            lost(
                store,
                env,
                id,
                None,
                &format!(
                    "spawn failed: {}",
                    spawn_text.as_deref().unwrap_or("no task")
                ),
            ),
            false,
        ),
    };
    if let Err(error) = moved {
        let text = spawn_text.as_ref().map_or_else(
            || format!("{error:#}"),
            |spawn| format!("{error:#} (after the spawn failed: {spawn})"),
        );
        log_error(store, env, Some(epic), Some(id), &text, failed);
    }
    held
}

/// Blocks a claimed child `task_lost` with `note` cut to one line the status tag can hold; the whole error is in the
/// `epic-runner-error` event. The move is logged for `task` when the failed spawn left one, so a retry of its launch finds
/// the child.
fn lost(store: &mut Store, env: &Env<'_>, id: i64, task: Option<TaskId>, note: &str) -> Result<()> {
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
    let block = BacklogMove {
        actor_task: task,
        ..block
    };
    store.move_backlog_item(id, &block)?;
    Ok(())
}

fn link(store: &mut Store, env: &Env<'_>, id: i64, (task, via): (TaskId, MoveVia)) -> Result<()> {
    let link = BacklogMove {
        link: Some(task),
        ..BacklogMove::new(Target::InProgress, BacklogActor::Headwork, env.actor, true)
            .with_via(via)
    };
    store.move_backlog_item(id, &link)?;
    Ok(())
}

/// The grace a claim gets before [`reconcile`] settles it: a spawn takes seconds, so a claim older than this was cut
/// off (a crash, a killed tick, a failed link).
const CLAIM_GRACE_S: u32 = 600;

/// The note of a claim [`reconcile`] found with no task.
const NEVER_LINKED: &str = "claimed but never linked";

/// Settles each child of `epic` the runner claimed over [`CLAIM_GRACE_S`] ago that no task holds: linked to the live
/// task named for it (`e<epic>-<child>`, `-<words>`, `-2`), else blocked `task_lost` as [`NEVER_LINKED`].
fn reconcile(store: &mut Store, env: &Env<'_>, epic: i64, failed: &mut bool) -> Result<()> {
    for id in store.stale_epic_claims(epic, CLAIM_GRACE_S)? {
        let child = store.backlog_item(id)?;
        let base = child_slug(epic, id, &child.draft.text);
        let task = store.live_task_runner_named(&child.draft.project, &base)?;
        let moved = match task {
            Some(task) => {
                claimed_via(store, &child).and_then(|via| link(store, env, id, (task, via)))
            }
            None => lost(store, env, id, None, NEVER_LINKED),
        };
        if let Err(error) = moved {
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

/// The move that links a claimed child to its task: [`MoveVia::EarlyStart`] when a dependency of it is not done (an early
/// claim), else a plain link.
fn claimed_via(store: &Store, child: &BacklogItem) -> Result<MoveVia> {
    for dep in &child.deps {
        if store.backlog_item(*dep)?.draft.status != BacklogStatus::Done {
            return Ok(MoveVia::EarlyStart);
        }
    }
    Ok(MoveVia::Plain)
}

/// What a child's spawn needs: its task request (whose project and slug make the task's name), its brief, and whether
/// it explores.
#[derive(Debug)]
struct ChildSpawn {
    request: TaskRequest,
    brief: String,
    explore: bool,
    part: Option<PartStart>,
}

/// Where a part of an integration epic starts (`docs/decisions/2026-11-29-epic-integration-branch.md`, point 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PartStart {
    /// The epic.
    pub(crate) epic: i64,
    /// The branch the part starts from: the epic branch, or the dependency's branch for an early start.
    pub(crate) branch: String,
    /// The dependency it starts on early.
    pub(crate) dep_item: Option<i64>,
}

impl PartStart {
    pub(crate) fn base(&self) -> PartBase<'_> {
        PartBase {
            epic: self.epic,
            branch: &self.branch,
            dep_item: self.dep_item,
        }
    }
}

fn spawn_child(
    store: &mut Store,
    env: &Env<'_>,
    epic: &BacklogItem,
    child: &BacklogItem,
    early_on: Option<&(i64, String)>,
) -> Result<(Task, Vec<Pumped>), SpawnFailure> {
    let unnamed = |error| SpawnFailure { name: None, error };
    let prepared = prepare(store, env, epic, child, early_on).map_err(unnamed)?;
    let name = format!("{}/{}", prepared.request.project, prepared.request.slug);
    let named = |error| SpawnFailure {
        name: Some(name.clone()),
        error,
    };
    let incoming = env.home.root().join("incoming");
    std::fs::create_dir_all(&incoming)
        .map_err(anyhow::Error::from)
        .map_err(unnamed)?;
    let stem = format!("{}-{}", prepared.request.project, prepared.request.slug);
    let file = write_new(&incoming, &stem, &prepared.brief).map_err(unnamed)?;
    let request = SpawnRequest {
        holds: TaskHolds::default(),
        request: prepared.request,
        brief: &file,
        depends_on: None,
        permission_mode: PermissionMode::Auto,
        allow_ask: &[],
        epic: prepared.explore.then_some(Explored::Epic(epic.id)),
        base: prepared.part.as_ref().map(PartStart::base),
    };
    let spawned = spawn_on_item(store, env, &request, child.id, MoveVia::Spawn);
    std::fs::remove_file(&file).ok();
    spawned.map_err(named)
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
    /// Where a part of an integration epic starts, computed afresh.
    pub(crate) part: Option<PartStart>,
}

/// What a respawn of an epic child comes to.
#[derive(Debug)]
pub(crate) enum Respawn {
    /// The child starts again.
    Ready(ChildRespawn),
    /// The child of an integration epic waits for its dependencies: it stays blocked. Says which and why.
    Waiting(String),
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
) -> Result<Respawn> {
    let parent = child
        .parent
        .ok_or_else(|| anyhow!("#{} is in no epic", child.id))?;
    let epic = store.backlog_item(parent)?;
    let early = match respawn_base(store, &epic, child)? {
        RespawnBase::Epic => None,
        RespawnBase::Early(dep, branch) => Some((dep, branch)),
        RespawnBase::Wait(why) => return Ok(Respawn::Waiting(why)),
    };
    let prepared = prepare(store, env, &epic, child, early.as_ref())?;
    Ok(Respawn::Ready(ChildRespawn {
        request: prepared.request,
        brief: prepared.brief,
        epic: prepared.explore.then_some(epic.id),
        part: prepared.part,
    }))
}

/// Where a respawned child of an epic starts, computed afresh.
#[derive(Debug, PartialEq, Eq)]
enum RespawnBase {
    /// On the epic branch, or with no base when the epic has no integration branch: every dependency is done.
    Epic,
    /// On the branch of its one dependency that is not done but code-done, the item and its branch.
    Early(i64, String),
    /// Not respawned: it waits on its dependencies.
    Wait(String),
}

/// The base of a respawn of `child` in `epic`: the epic branch when every dependency is done, the dependency's branch when
/// exactly one is not done and it is code-done, else it waits (`docs/decisions/2026-11-29-epic-integration-branch.md`,
/// point 9). An epic with no integration branch, an explore child and a child with no dependency need no base.
fn respawn_base(store: &Store, epic: &BacklogItem, child: &BacklogItem) -> Result<RespawnBase> {
    let Some(branch) = store.epic_branch(epic.id)? else {
        return Ok(RespawnBase::Epic);
    };
    if store
        .backlog_plan(child.id)?
        .task_kind
        .as_deref()
        .is_some_and(|kind| kind == EXPLORE_KIND)
    {
        return Ok(RespawnBase::Epic);
    }
    let facts = store.epic_facts(epic.id, true, |_, _| None)?;
    let Some(fact) = facts
        .children
        .iter()
        .find(|fact| fact.id == child.id && !fact.foreign)
    else {
        return Ok(RespawnBase::Epic);
    };
    let waiting: Vec<_> = fact.deps.iter().filter(|dep| !dep.done).collect();
    match waiting.as_slice() {
        [] => Ok(RespawnBase::Epic),
        [only] if branch.integration_item != Some(child.id) => {
            Ok(only.code_done.as_ref().map_or_else(
                || RespawnBase::Wait(format!("#{} is not code-done", only.item)),
                |code| RespawnBase::Early(only.item, code.clone()),
            ))
        }
        many => Ok(RespawnBase::Wait(
            many.iter()
                .map(|dep| format!("#{}", dep.item))
                .collect::<Vec<_>>()
                .join(", "),
        )),
    }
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
    /// The merge mode a replaced task had, kept over the plan's and the configured default.
    pub(crate) merge: Option<MergeMode>,
    /// The backlog item the task starts from, named in a `flags-refused` event.
    pub(crate) item: i64,
    /// Who the flag decision of a planned review is recorded as: the user for a start of the user's own flags.
    pub(crate) decided_by: DecidedBy,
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
    let allow_asks = plan.brief.as_deref().is_some_and(|brief| {
        !headwork_core::user_go::named_user_only(brief, &env.config.all_user_only()).is_empty()
    }) || !crate::ops::backlog::item_commands(
        store,
        env.config,
        &project,
        &kind,
        defaults.item,
        MoveVia::Spawn,
    )?
    .commands
    .is_empty();
    let facts = super::super::flags::table_facts(env.config, &project, &kind, allow_asks);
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
    let (merge, refused) = facts
        .merge
        .planned_merge(defaults.merge, plan.merge, table.review);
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
    Ok(TaskRequest {
        project,
        slug,
        close: plan.close.unwrap_or(table.close),
        kind,
        model: Some(planned_model.or(defaults.model).unwrap_or(table.model)),
        effort: plan.effort.or(table.effort),
        in_main: defaults.in_main,
        keep: false,
        review: table.review,
        decision,
        merge,
    })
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
    early: Option<&(i64, String)>,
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
    let slug_base = child_slug(epic.id, child.id, &child.draft.text);
    let request = planned_request(
        store,
        env,
        &child.draft.project,
        &plan,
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
    let mut brief = runner_brief(&brief, plan.as_deref());
    let mut request = request;
    let part = part_start(store, epic, child, explore, early)?;
    if let (Some(part), Some(row)) = (&part, store.epic_branch(epic.id)?) {
        if row.integration_item == Some(child.id) {
            set_integration_review(env, &mut request)?;
        } else {
            let early_on = part.dep_item.map(|dep| (dep, part.branch.as_str()));
            brief = format!(
                "{}\n\n{}",
                brief.trim_end(),
                branch_section(&part.branch, &row.branch, early_on)
            );
        }
    }
    Ok(ChildSpawn {
        request,
        brief,
        explore,
        part,
    })
}

/// Gives the integration child's request its own review level and flag decision.
pub(crate) fn set_integration_review(env: &Env<'_>, request: &mut TaskRequest) -> Result<()> {
    request.review = review_from_number(env.config.epics.integration_review)
        .map_err(|level| anyhow!("[epics] integration_review {level} is not 1 or 2"))?;
    request.decision = Some(FlagDecision {
        decided_by: DecidedBy::Judged,
        reason: INTEGRATION_REVIEW_REASON.to_owned(),
    });
    request.merge =
        super::super::flags::merge_facts(env.config, &request.project, &request.kind, false)
            .unnamed_mode(request.review);
    Ok(())
}

/// Where the part `child` of `epic` starts, when the epic has an integration branch and the child is not `explore`: the
/// epic branch, or the branch of the dependency it starts on early (`early`).
pub(crate) fn part_start(
    store: &Store,
    epic: &BacklogItem,
    child: &BacklogItem,
    explore: bool,
    early: Option<&(i64, String)>,
) -> Result<Option<PartStart>> {
    if explore || child.draft.project != epic.draft.project {
        return Ok(None);
    }
    let Some(row) = store.epic_branch(epic.id)? else {
        return Ok(None);
    };
    if row.integration_item == Some(child.id) {
        return Ok(Some(PartStart {
            epic: epic.id,
            branch: row.branch,
            dep_item: None,
        }));
    }
    Ok(Some(match early {
        Some((dep, branch)) => PartStart {
            epic: epic.id,
            branch: branch.clone(),
            dep_item: Some(*dep),
        },
        None => PartStart {
            epic: epic.id,
            branch: row.branch,
            dep_item: None,
        },
    }))
}

/// Where a hand start of an epic's child stands: its epic, and the dependency it may start on early.
#[derive(Debug)]
pub(crate) struct HandPlan {
    epic: BacklogItem,
    /// The dependency item and branch of an early start.
    pub(crate) early: Option<(i64, String)>,
}

/// Whether epic `epic` runs on an integration branch: the runner's own test.
fn is_integration(store: &Store, env: &Env<'_>, epic: &BacklogItem) -> Result<bool> {
    let project = ProjectName::new(epic.draft.project.as_str())
        .ok()
        .and_then(|name| env.config.project(&name));
    let takes = project.is_some_and(takes_integration);
    Ok(becomes_integration(&IntegrationFacts {
        config_on: env.config.epics.integration_for(project),
        takes,
        progress: BranchProgress::of(
            store.epic_branch(epic.id)?.is_some(),
            store.epic_started_part(epic.id)?,
        ),
    }))
}

/// The plan of starting `item` by hand as a part of its epic, or `None` when it is not one: no epic, an epic that is not in
/// progress or takes no integration branch, an `explore` kind, a task in the main checkout, or a task of another project
/// than the epic's. A child blocked on its dependencies plans an early start only when the runner would start it early
/// (one code-done dependency, the rest done); with any other open dependency it plans nothing and the ordinary guard
/// refuses the start. Nothing is written.
///
/// # Errors
///
/// Fails on a store error.
pub(crate) fn hand_plan(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    request: &TaskRequest,
) -> Result<Option<HandPlan>> {
    let Some(epic_id) = item.parent else {
        return Ok(None);
    };
    let epic = store.backlog_item(epic_id)?;
    let elsewhere = request.project.as_str() != epic.draft.project;
    if request.kind == EXPLORE_KIND
        || request.in_main
        || elsewhere
        || epic.kind != ItemKind::Epic
        || epic.draft.status != BacklogStatus::InProgress
        || !is_integration(store, env, &epic)?
    {
        return Ok(None);
    }
    let facts = store.epic_facts(epic.id, true, |project, kind| {
        child_skip(env.config, project, kind)
    })?;
    let child = facts.children.iter().find(|child| child.id == item.id);
    if let Some(child) = child
        && let Some(why) = waits_reason(child, &facts)
    {
        return Err(Refusal::guard(format!(
            "backlog item {} {why}: its code is done but not merged, so a part of epic #{} started now would be cut without \
             it; start it once that is merged",
            item.id, epic.id
        ))
        .into());
    }
    let waits = matches!(
        item.draft.status,
        BacklogStatus::Blocked(headwork_core::backlog::Block {
            reason: BlockReason::Depends,
            ..
        })
    );
    if !waits {
        return Ok(Some(HandPlan { epic, early: None }));
    }
    let early = child.and_then(|child| headwork_core::backlog::early_ready(child, &facts));
    Ok(early.map(|early| HandPlan {
        epic,
        early: Some(early),
    }))
}

/// Where a part started by hand begins: its base, and the `## Branch` section to append to its brief (`None` for the
/// epic's integration child, whose pull request goes to the default branch).
#[derive(Debug)]
pub(crate) struct HandStart {
    pub(crate) part: PartStart,
    /// Whether it is the integration child, which gets its own review level.
    pub(crate) integration: bool,
    pub(crate) section: Option<String>,
}

/// Makes sure the epic of `plan` has its branch ([`ensure_epic_branch`]) and works out where `item` starts, as the runner
/// does for a child of its own.
///
/// # Errors
///
/// Fails when the branch cannot be made or on a store error.
pub(crate) fn hand_start(
    store: &mut Store,
    env: &Env<'_>,
    plan: &HandPlan,
    item: &BacklogItem,
) -> Result<HandStart> {
    let row = ensure_epic_branch(store, env, &plan.epic)?;
    let part = part_start(store, &plan.epic, item, false, plan.early.as_ref())?
        .ok_or_else(|| anyhow!("epic #{} has no branch", plan.epic.id))?;
    let section = (row.integration_item != Some(item.id)).then(|| {
        let early_on = part.dep_item.map(|dep| (dep, part.branch.as_str()));
        branch_section(&part.branch, &row.branch, early_on)
    });
    Ok(HandStart {
        part,
        integration: row.integration_item == Some(item.id),
        section,
    })
}

/// The epic an `--after` task and `item` both belong to, when it runs on an integration branch.
///
/// # Errors
///
/// Fails on a store error.
pub(crate) fn shared_integration_epic(
    store: &Store,
    env: &Env<'_>,
    item: &BacklogItem,
    after: TaskId,
) -> Result<Option<i64>> {
    let Some(epic_id) = item.parent else {
        return Ok(None);
    };
    let same = store
        .backlog_items_of_task(after)?
        .iter()
        .any(|other| other.parent == Some(epic_id));
    if !same {
        return Ok(None);
    }
    let epic = store.backlog_item(epic_id)?;
    Ok(is_integration(store, env, &epic)?.then_some(epic_id))
}

#[cfg(test)]
mod tests {
    use headwork_adapters::git::CheckInfo;
    use headwork_adapters::git::{FakeGit, GitHostError, PrComment, PrInfo};

    use super::*;

    const GITHUB: &str = "git@github.com:Ivan091/demo.git";
    const BRANCH: &str = "epic-1-sand";

    fn pr(state: PrState) -> PrInfo {
        PrInfo {
            repo: "Ivan091/demo".to_owned(),
            number: 7,
            url: "https://github.com/Ivan091/demo/pull/7".to_owned(),
            state,
            created_at: None,
            facts: headwork_core::PrFacts::default(),
        }
    }

    fn lookup(host: &dyn GitHost, origin: Option<&str>) -> PrLookup {
        epic_branch_pr(host, Path::new("main"), origin, BRANCH)
    }

    #[derive(Debug)]
    struct Down;

    impl GitHost for Down {
        fn pr_for_branch(&self, _: &Path, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_url(&self, _: &str) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_by_number(&self, _: &Path, _: i64) -> Result<Option<PrInfo>, GitHostError> {
            Err(down())
        }

        fn pr_checks(&self, _: &Path, _: i64) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_checks_by_url(&self, _: &str) -> Result<Vec<CheckInfo>, GitHostError> {
            Err(down())
        }

        fn pr_text_by_url(&self, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn pr_comments(&self, _: &str) -> Result<Vec<PrComment>, GitHostError> {
            Err(down())
        }

        fn post_pr_reply(&self, _: &str, _: Option<&str>, _: &str) -> Result<String, GitHostError> {
            Err(down())
        }

        fn current_user(&self) -> Result<String, GitHostError> {
            Err(down())
        }
    }

    fn down() -> GitHostError {
        GitHostError::Failed {
            command: "pr view".to_owned(),
            message: "not signed in".to_owned(),
        }
    }

    #[test]
    fn an_open_pull_request_from_the_branch_is_found() {
        let host = FakeGit::new();
        host.set(BRANCH, pr(PrState::Open));
        assert_eq!(
            lookup(&host, Some(GITHUB)),
            PrLookup::Open("https://github.com/Ivan091/demo/pull/7".to_owned())
        );
    }

    #[test]
    fn a_closed_merged_or_missing_pull_request_is_no_pull_request() {
        let host = FakeGit::new();
        assert_eq!(lookup(&host, Some(GITHUB)), PrLookup::NoPr);
        host.set(BRANCH, pr(PrState::Closed));
        assert_eq!(lookup(&host, Some(GITHUB)), PrLookup::NoPr);
        host.set(BRANCH, pr(PrState::Merged));
        assert_eq!(lookup(&host, Some(GITHUB)), PrLookup::NoPr);
    }

    #[test]
    fn a_host_that_cannot_answer_fails_the_lookup_with_its_reason() {
        let found = lookup(&Down, Some(GITHUB));
        assert!(
            matches!(&found, PrLookup::Failed(why) if why.contains("not signed in")),
            "{found:?}"
        );
    }

    #[test]
    fn an_origin_off_github_or_missing_is_never_asked() {
        let host = FakeGit::new();
        host.set(BRANCH, pr(PrState::Open));
        for origin in [
            None,
            Some("C:/work/origin.git"),
            Some("git@gitlab.com:o/r.git"),
        ] {
            assert_eq!(lookup(&Down, origin), PrLookup::Skipped, "{origin:?}");
        }
        assert_eq!(lookup(&host, None), PrLookup::Skipped);
    }
}
