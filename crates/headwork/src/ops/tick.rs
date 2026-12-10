//! `tick`: the watchdog and reconciler of design section 3.4. One run compares the store with reality and records
//! what it finds.
//!
//! Recording what happened is bookkeeping and always runs: a spawn that timed out, a pane that vanished, a pull
//! request that merged, the queue, answers to the tick's own asks. Ending things (processes, merged tasks past their
//! grace, runaway writers) is enforcement and runs only with `hooks.enforce`; in shadow mode the tick reports each as
//! a `shadow` finding and acts on none. The exceptions are the stages of [`TickStage`], fixed in code: the checked
//! close of a merged task past its grace and the ending of a closing task's own session act whatever `hooks.enforce`
//! says. A finding that stands is logged once and cleared when it ends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use headwork_adapters::branch_diff::BranchDiff;
use headwork_adapters::disk::{Disks, large_files, volume_of};
use headwork_adapters::git::GitHost;
use headwork_adapters::host::{Choice, Key, SurfaceId, WorkspaceId};
use headwork_core::backlog::{
    BacklogActor, BlockReason, ItemStatus, Target, block_note_from_error,
};
use headwork_core::config::{CrashResume, ResumeOccasion};
use headwork_core::exit::ExitMode;
use headwork_core::gate::{GateClass, Owner, lasted_minutes};
use headwork_core::ladder::{self, LadderFacts, Rung};
use headwork_core::lifecycle::{CloseCause, CloseFacts, MergeSource, PrEnd, WorktreeEnd};
use headwork_core::slots::WaitFacts;
use headwork_core::stuck::{ESCALATED_RETELL_S, ReviewView, StuckCause, StuckFacts, StuckVerdict};
use headwork_core::tick_cadence::Pass;
use headwork_core::watch::{self, DiskLevel, Limits, MergedSession, Runaway, Stuck, TickStage};
use headwork_core::{
    Actor, AskState, FindingId, MachineMode, ProjectName, PullState, SessionState, TaskShape,
    TaskState, Trigger, UnsettledFallback,
};
use headwork_store::{
    BacklogMove, EVENT_LAUNCH_RETRY, IntegrationPart, LaunchRetry, SessionClock, SessionRow, Store,
    Task, TaskId,
};
use serde::Serialize;

use super::close::{RemovalMode, finish, removal_status, remove_worktree, surface_present};
use super::exit::ExitTarget;
use super::lost::{self, LostCause, RUNNING};
use super::resume::TaskOutcome;
use super::rules::{self, fnv1a};
use super::session_procs;
use super::spawn::{Pumped, pump};
use super::update::{self as updates, Triggered, TriggeredBy, UpdateStarter};
use super::{Env, slashed};
use headwork_core::removal::RemovalDecision;

/// Seconds a finding must have stood quiet before a changed actionable cause is told.
/// The rules of findings an older build raised and this one no longer does.
/// How long a held item waits before `item-held-long` stands.
const HELD_LONG_HOURS: u32 = 24;

const RETIRED_FINDINGS: [&str; 2] = ["config-stale", "config-drift"];

const CAUSE_CHANGE_QUIET_S: u64 = 1800;

/// Why a merged task is still open: the guard's `refusal`, or, when the guard passes, that the close has not run yet
/// or that the merged-grace stage is in shadow and will not run.
#[must_use]
pub fn merged_idle_reason(stage_acts: bool, refusal: Option<String>) -> String {
    refusal.unwrap_or_else(|| {
        if stage_acts {
            "the close has not run yet".to_owned()
        } else {
            "shadow: the tick's merged-grace close is off, close it with `headwork close`"
                .to_owned()
        }
    })
}

/// Seconds a launch failure must stand before the tick retries it, so a host that is only slow can settle.
const LAUNCH_RETRY_AFTER_S: u64 = 60;

/// Seconds after which a launch failure is too old to retry; older failures are left to the user.
const LAUNCH_RETRY_UNTIL_S: u64 = 3600;

/// Seconds a task must have been interrupted before the tick resumes it by itself.
const AUTO_RESUME_SETTLE_S: u64 = 600;

/// Seconds after one automatic resume of a task during which the tick resumes it no more.
const AUTO_RESUME_CAP_S: u64 = 12 * 3600;

/// The event of a notice for the user held while the host did not answer, with its `rule`
/// and `text`.
pub const EVENT_NOTICE_HELD: &str = "notice-held";

/// The event of a held notice sent once the host answered, with the held event's `id`: the cursor of the held notices.
pub const EVENT_NOTICE_SENT: &str = "notice-sent";

/// The event of an automatic resume of an interrupted task, with its `outcome`.
const EVENT_AUTO_RESUME: &str = "auto-resume";

/// The topic of the ask about a worktree that cannot be removed.
pub(super) const WORKTREE_TOPIC: &str = "worktree";

/// The event of a nudge line typed into a quiet session's pane, with its `cause` word and `text`.
const EVENT_NUDGE: &str = "nudge";

/// The event of a nudge that shadow mode only logged, with its `cause` word and `text`.
const EVENT_WOULD_NUDGE: &str = "would-nudge";

fn stuck_key(session: &str) -> String {
    format!("stuck:{session}")
}

/// The topic once its answer was carried out.
const WORKTREE_DONE: &str = "worktree-handled";

/// How long a session whose `claude` left on the exit ladder gets for its launcher to record the exit before the tick
/// ends what is left.
const LAUNCHER_AFTER_EXIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The answer that keeps the worktree.
pub const KEEP_WORKTREE: &str = "Keep the worktree (Recommended)";

/// The answer that deletes it, changes and all.
pub const DELETE_WORKTREE: &str = "Delete it";

/// The topic of the ask about a session stopped at Claude Code's folder trust prompt.
const TRUST_TOPIC: &str = "trust";

/// The topic once the prompt went away or its answer was carried out.
const TRUST_DONE: &str = "trust-handled";

/// The answer that trusts the folder; the pane's blocked state sends `1`, the dialog's "Yes".
pub const TRUST_FOLDER: &str = "Trust the folder (Recommended)";

/// The answer that does not; the pane's blocked state sends `2`, the dialog's "No, exit".
pub const DONT_TRUST_FOLDER: &str = "Do not trust it: the session exits";

/// Carries out the answer to a task's `worktree` ask, once.
///
/// `Keep` records the worktree `kept`, `Delete` removes it with its changes. Nothing else deletes a worktree that has
/// changes, and an ask with no answer changes nothing.
///
/// # Errors
///
/// Returns the store's or the remove command's failure.
pub fn carry_out_worktree_answer(store: &mut Store, env: &Env<'_>, id: TaskId) -> Result<()> {
    let Some(ask) = store.topic_ask(id, WORKTREE_TOPIC)? else {
        return Ok(());
    };
    let (AskState::Answered, Some(answer)) = (ask.state, ask.answer) else {
        return Ok(());
    };
    if answer.starts_with("Keep") {
        store.set_worktree_state(id, "kept", env.actor)?;
    } else if answer.starts_with("Delete") {
        store.clear_removal_attempts(id)?;
        remove_worktree(store, env, id, RemovalMode::Delete)?;
    }
    store.set_ask_topic(ask.id, WORKTREE_DONE)?;
    Ok(())
}

/// What the tick acts with besides the store.
#[derive(Debug, Clone, Copy)]
pub struct TickEnv<'a> {
    /// The host, config and actor.
    pub env: &'a Env<'a>,
    /// The git host.
    pub git: &'a dyn GitHost,
    /// The machine's disks.
    pub disks: &'a dyn Disks,
    /// The temp folder.
    pub temp: &'a Path,
    /// The thresholds; [`Limits::from_config`] in production.
    pub limits: Limits,
    /// Starts a detached `headwork update` when a poll is due; [`super::update::Detached`] in production.
    pub updates: &'a dyn UpdateStarter,
    /// The processes, to tell whether a session that waits on the user runs anything; [`super::waiting::LiveSlots`]
    /// in production.
    pub slots: &'a dyn super::waiting::SlotProbe,
    /// The files a part's branch adds against its base; [`headwork_adapters::branch_diff::SystemBranchDiff`] in production.
    pub branches: &'a dyn BranchDiff,
    /// Keeps the dashboard running; [`super::dash::SystemDash`] in production.
    pub dash: &'a dyn super::dash::DashStarter,
}

/// Event: the tick took away a gate slot or waiter file whose process is gone.
pub const EVENT_GATE_REAPED: &str = "gate-reaped";

/// What the tick did about a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// The tick acted, or recorded the change.
    Applied,
    /// Enforcement is off: the tick would have acted.
    Shadow,
    /// A condition the tick reports and leaves to someone else.
    Standing,
}

/// The event that records the user was told a queued task waits on a dependency that is gone.
const DEAD_DEPENDENCY_TOLD: &str = "dead-dependency-told";

/// Seconds before the user is told again of a task still waiting on a dead dependency.
const DEAD_DEPENDENCY_RENOTIFY_S: u64 = 24 * 3600;

/// One finding of a tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    /// The rule.
    pub rule: FindingId,
    /// The task, if the finding is about one.
    pub task: Option<String>,
    /// What was done.
    pub status: Status,
    /// The details.
    pub detail: String,
}

/// What one tick did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TickReport {
    /// Whether enforcement was on.
    pub enforce: bool,
    /// Whether the terminal host answered.
    pub host_up: bool,
    /// The queue was held back because a disk is nearly full.
    pub queue_paused: bool,
    /// The findings of this run.
    pub lines: Vec<Line>,
    /// What the queue started.
    pub started: Vec<Pumped>,
    /// The `headwork update` started because a poll was due (`[update] poll_min`), when one was.
    pub update: Option<Triggered>,
    /// What the read of the transcripts changed since the last read did (`docs/usage.md`).
    pub usage: Option<super::usage::IngestReport>,
    /// The per-response rows older than `[usage] keep_days` this run summed per day, when there were any.
    pub usage_rolled_up: Option<headwork_store::RolledUp>,
}

/// Runs one tick.
///
/// # Errors
///
/// Fails when the store fails; a failing host, git host or disk is reported as a finding instead.
pub fn tick(store: &mut Store, tick_env: &TickEnv<'_>) -> Result<TickReport> {
    tick_pass(store, tick_env, Pass::Full, &mut TickCache::default())
}

/// What a long-lived loop keeps from one pass to the next.
///
/// A fast pass then asks nothing it already knows: whether the host answered and whether the queue was held back, both as
/// the last full pass found them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickCache {
    host_up: Option<bool>,
    queue_paused: bool,
}

/// Runs one pass of the tick: every stage for [`Pass::Full`], only the fast stages (`headwork_core::tick_cadence`) for
/// [`Pass::Fast`], which also leaves the sweeps and the tick stamp to the next full pass.
///
/// # Errors
///
/// Fails when the store fails; a failing host, git host or disk is reported as a finding instead.
pub fn tick_pass(
    store: &mut Store,
    tick_env: &TickEnv<'_>,
    pass: Pass,
    cache: &mut TickCache,
) -> Result<TickReport> {
    let env = tick_env.env;
    let host_up = match (pass, cache.host_up) {
        (Pass::Fast, Some(up)) => up,
        _ => env.host.ping().is_ok(),
    };
    let mut run = Run {
        store,
        t: tick_env,
        limits: tick_env.limits,
        enforce: env.config.hooks.enforce,
        pass,
        seen: BTreeMap::new(),
        stopped: Vec::new(),
        fetched: BTreeSet::new(),
        report: TickReport {
            enforce: env.config.hooks.enforce,
            host_up,
            queue_paused: pass == Pass::Fast && cache.queue_paused,
            lines: Vec::new(),
            started: Vec::new(),
            update: None,
            usage: None,
            usage_rolled_up: None,
        },
    };
    run.stage("rules", Run::rules)?;
    run.stage("trust_prompts", Run::trust_prompts)?;
    run.stage("spawn_timeouts", Run::spawn_timeouts)?;
    run.stage("launch_retries", Run::launch_retries)?;
    run.stage("lost_sessions", Run::lost_sessions)?;
    run.stage("auto_resumes", Run::auto_resumes)?;
    run.stage("orphan_panes", Run::orphan_panes)?;
    run.stage("titles", |run| run.titles())?;
    run.stage("pull_requests", Run::pull_requests)?;
    run.stage("pr_comments", Run::pr_comments)?;
    run.stage("merged_grace", Run::merged_grace)?;
    run.stage("merged_idle", Run::merged_idle)?;
    run.stage("closing", Run::closing)?;
    run.stage("parts", Run::parts)?;
    run.stage("reviews", Run::reviews)?;
    run.stage("gates", Run::gates)?;
    run.stage("disks", Run::disks)?;
    run.stage("runaway", Run::runaway)?;
    run.stage("reap", Run::reap)?;
    run.stage("stuck", Run::stuck)?;
    run.stage("ladder", Run::ladder)?;
    run.stage("many_sessions", Run::many_sessions)?;
    run.stage("asks", Run::asks)?;
    run.stage("waiting", Run::waiting)?;
    run.stage("queue", Run::queue)?;
    run.stage("dead_dependencies", Run::dead_dependencies)?;
    run.stage("update", Run::update)?;
    run.stage("config", Run::retired_config_findings)?;
    run.stage("migrations", Run::migrations)?;
    run.stage("epics", Run::epics)?;
    run.stage("dispatch", Run::dispatch_pause)?;
    run.stage("items", Run::items)?;
    run.stage("store_backup", Run::store_backup)?;
    run.stage("refine", Run::refine)?;
    run.stage("digest", Run::digest)?;
    run.stage("push_outbox", Run::push_outbox)?;
    run.stage("held_notices", Run::held_notices)?;
    run.stage("dash", Run::dash)?;
    run.stage("usage", Run::usage)?;
    cache.host_up = Some(run.report.host_up);
    cache.queue_paused = run.report.queue_paused;
    if pass == Pass::Full {
        run.sweep(FindingId::TickError)?;
        run.sweep(FindingId::TickHung)?;
        run.store.record_tick()?;
    }
    Ok(run.report)
}

struct Run<'a, 'b> {
    store: &'a mut Store,
    t: &'a TickEnv<'b>,
    limits: Limits,
    enforce: bool,
    pass: Pass,
    seen: BTreeMap<FindingId, Vec<String>>,
    stopped: Vec<String>,
    fetched: BTreeSet<String>,
    report: TickReport,
}

impl<'b> Run<'_, 'b> {
    const fn env(&self) -> &'b Env<'b> {
        self.t.env
    }

    const fn actor(&self) -> Actor {
        self.t.env.actor
    }

    fn name(&self, id: TaskId) -> Result<String> {
        Ok(self.store.task(id)?.name.to_string())
    }

    fn applied(
        &mut self,
        rule: FindingId,
        task: Option<TaskId>,
        detail: serde_json::Value,
    ) -> Result<()> {
        let name = task.map(|id| self.name(id)).transpose()?;
        let session = match task {
            Some(id) => self.store.session_of(id)?.map(|s| s.id),
            None => None,
        };
        let text = detail.to_string();
        let mut data = serde_json::Map::new();
        data.insert("rule".to_owned(), serde_json::to_value(rule)?);
        data.insert("detail".to_owned(), detail);
        let data = serde_json::Value::Object(data);
        self.store
            .append_event(self.actor(), task, session.as_deref(), "finding", &data)?;
        self.report.lines.push(Line {
            rule,
            task: name,
            status: Status::Applied,
            detail: text,
        });
        Ok(())
    }

    fn standing(
        &mut self,
        key: &str,
        rule: FindingId,
        task: Option<TaskId>,
        status: Status,
        detail: &serde_json::Value,
        notice: Option<&str>,
    ) -> Result<bool> {
        let name = task.map(|id| self.name(id)).transpose()?;
        self.seen.entry(rule).or_default().push(key.to_owned());
        let actor = self.actor();
        let is_new = self.store.raise_finding(key, rule, task, detail, actor)?;
        if let Some(text) = notice {
            if is_new {
                self.notify_finding(rule, text);
            } else if self.report.host_up && self.retell_due(key, rule)? {
                self.notify_finding(rule, &format!("Still open: {text}"));
                self.store.note_finding_told(key, rule, task, actor)?;
            }
        }
        self.report.lines.push(Line {
            rule,
            task: name,
            status,
            detail: detail.to_string(),
        });
        Ok(is_new)
    }

    /// Tells the user `text` through the notifier, as a finding of `rule` (`[notify] push` decides whether it pushes). While
    /// the host does not answer, a notice that would push is held as an [`EVENT_NOTICE_HELD`] event and sent by
    /// [`Self::held_notices`] once it does.
    fn tell_user(&self, rule: FindingId, text: &str) -> Result<bool> {
        if self.report.host_up {
            self.notify_finding(rule, text);
        } else if self.env().config.notify.pushes(rule) {
            let actor = self.actor();
            self.store.append_event(
                actor,
                None,
                None,
                EVENT_NOTICE_HELD,
                &serde_json::json!({ "rule": rule, "text": text }),
            )?;
        }
        Ok(true)
    }

    /// Sends the notices held while the host did not answer, oldest first, once it does. The
    /// cursor is the id of the last held event sent, kept as [`EVENT_NOTICE_SENT`]; it moves after each notification, so a
    /// notice is sent once.
    fn held_notices(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        let after = self
            .store
            .last_event_id_field(EVENT_NOTICE_SENT)?
            .and_then(|id| id.parse::<i64>().ok())
            .unwrap_or(0);
        let held = self
            .store
            .events_of_kind_after(EVENT_NOTICE_HELD, after, 100)?;
        let actor = self.actor();
        for event in held {
            if let Some(text) = event.data.get("text").and_then(serde_json::Value::as_str) {
                self.notify(text);
            }
            self.store.append_event(
                actor,
                None,
                None,
                EVENT_NOTICE_SENT,
                &serde_json::json!({ "id": event.id.to_string() }),
            )?;
        }
        Ok(())
    }

    fn retell_due(&self, key: &str, rule: FindingId) -> Result<bool> {
        let after = watch::retell_after(&self.env().config.watch, rule);
        if after.is_none() {
            return Ok(false);
        }
        let quiet = self.store.finding_quiet_s(key)?;
        Ok(quiet.is_some_and(|quiet| watch::retell_due(quiet, after)))
    }

    fn sweep(&mut self, rule: FindingId) -> Result<()> {
        let still = self.seen.remove(&rule).unwrap_or_default();
        let actor = self.actor();
        self.store.resolve_findings(rule, &still, actor)?;
        Ok(())
    }

    /// Pushes a finding's notice unless `[notify] push` keeps that kind digest-only.
    fn notify_finding(&self, rule: FindingId, text: &str) {
        if self.env().config.notify.pushes(rule) {
            self.notify(text);
        }
    }

    fn notify(&self, text: &str) {
        if self.report.host_up {
            drop(self.env().host.notify(text));
        }
    }

    fn error(&mut self, key: &str, task: Option<TaskId>, message: &str) -> Result<()> {
        self.standing(
            &format!("tick-error:{key}"),
            FindingId::TickError,
            task,
            Status::Standing,
            &serde_json::json!({ "error": message }),
            None,
        )
        .map(drop)
    }

    /// Resolves the open `config-stale` and `config-drift` findings an older build raised; the rules are retired
    /// (`docs/decisions/2026-12-07-retire-config-sync.md`).
    fn retired_config_findings(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let actor = self.actor();
        for rule in RETIRED_FINDINGS {
            self.store.resolve_retired_findings(rule, actor)?;
        }
        Ok(())
    }

    /// Keeps the standing finding `dispatch-paused-long` while dispatch has stood paused for more than
    /// [`super::dispatch::PAUSE_FINDING_DAYS`] days, so a pause is not forgotten.
    fn dispatch_pause(&mut self) -> Result<()> {
        let limit = super::dispatch::PAUSE_FINDING_DAYS * 86_400;
        if let Some(paused_s) = self.store.dispatch_paused_s()?
            && paused_s >= limit
        {
            let line = self.store.dispatch()?.line().unwrap_or_default();
            self.standing(
                "dispatch-paused-long",
                FindingId::DispatchPausedLong,
                None,
                Status::Standing,
                &serde_json::json!({ "days": paused_s / 86_400 }),
                Some(&format!(
                    "{line}: `headwork dispatch resume` starts what waits"
                )),
            )?;
        }
        self.sweep(FindingId::DispatchPausedLong)
    }

    /// Keeps the standing finding `epic-runner-error` for each epic in progress whose runner step failed last, and
    /// `epic-churn` for each epic the runner blocked after `[epics] max_replans` re-plans, while
    /// that churn block stands (`Store::epic_churn_blocked`, `docs/backlog.md`, section 13).
    fn epics(&mut self) -> Result<()> {
        let blocked = self.store.backlog_items(&headwork_store::BacklogFilter {
            statuses: vec![ItemStatus::Blocked],
            ..headwork_store::BacklogFilter::default()
        })?;
        for item in blocked {
            let Some(block) = item
                .draft
                .status
                .block()
                .filter(|block| block.reason == BlockReason::Decision)
            else {
                continue;
            };
            if item.kind != headwork_core::backlog::ItemKind::Epic
                || !self.store.epic_churn_blocked(item.id)?
            {
                continue;
            }
            let note = block.note.clone().unwrap_or_default();
            self.standing(
                &format!("epic-churn:{}", item.id),
                FindingId::EpicChurn,
                None,
                Status::Standing,
                &serde_json::json!({ "epic": item.id, "note": note }),
                Some(&format!(
                    "epic #{} is blocked for your decision ({note}): unblock it to let the runner go on, or cancel it",
                    item.id
                )),
            )?;
        }
        self.sweep(FindingId::EpicChurn)?;
        let running = self.store.backlog_items(&headwork_store::BacklogFilter {
            statuses: vec![ItemStatus::InProgress],
            ..headwork_store::BacklogFilter::default()
        })?;
        for item in running
            .into_iter()
            .filter(|item| item.kind == headwork_core::backlog::ItemKind::Epic)
        {
            let Some(error) = self.store.runner_failing(Some(item.id))? else {
                continue;
            };
            let error = block_note_from_error(&error);
            self.standing(
                &format!("epic-runner-error:{}", item.id),
                FindingId::EpicRunnerError,
                None,
                Status::Standing,
                &serde_json::json!({ "epic": item.id, "error": error }),
                Some(&format!(
                    "the epic runner fails on epic #{}: {error}",
                    item.id
                )),
            )?;
        }
        if let Some(error) = self
            .store
            .runner_failing(None)?
            .map(|error| block_note_from_error(&error))
        {
            self.standing(
                "epic-runner-error:pass",
                FindingId::EpicRunnerError,
                None,
                Status::Standing,
                &serde_json::json!({ "epic": null, "error": error }),
                Some(&format!("the epic runner's pass fails: {error}")),
            )?;
        }
        self.sweep(FindingId::EpicRunnerError)?;
        self.stalled_items()?;
        self.integration_parts()?;
        self.sweep(FindingId::EpicMigrationSecond)?;
        self.sweep(FindingId::EpicMergedEarly)
    }

    /// Keeps `epic-child-stalled` for each child of an epic in progress the runner skipped that is still open with no task,
    /// and `item-held-long` for each open item with no task a live task has held for a day, until the item starts or ends.
    fn stalled_items(&mut self) -> Result<()> {
        for stalled in self.store.skipped_epic_children()? {
            let (item, epic, reason) = (stalled.item, stalled.epic, stalled.reason);
            self.standing(
                &format!("epic-child-stalled:{item}"),
                FindingId::EpicChildStalled,
                None,
                Status::Standing,
                &serde_json::json!({ "item": item, "epic": epic, "reason": reason }),
                Some(&format!(
                    "#{item} waits for you: the runner of epic #{} skipped it ({reason}); Start it on its ticket",
                    epic.unwrap_or_default()
                )),
            )?;
        }
        self.sweep(FindingId::EpicChildStalled)?;
        for stalled in self.store.long_held_items(HELD_LONG_HOURS)? {
            let (item, reason) = (stalled.item, stalled.reason);
            self.standing(
                &format!("item-held-long:{item}"),
                FindingId::ItemHeldLong,
                None,
                Status::Standing,
                &serde_json::json!({ "item": item, "reason": reason }),
                Some(&format!("#{item} has been held for over a day ({reason})")),
            )?;
        }
        self.sweep(FindingId::ItemHeldLong)
    }

    /// Keeps the standing finding `item-runner-error` while the item runner's newest status event is an
    /// `item-runner-error` (`Store::item_runner_failing`, `docs/backlog.md`, section 17), in a stage of its own so a failing
    /// epics stage never hides it.
    fn items(&mut self) -> Result<()> {
        if let Some(error) = self.store.item_runner_failing()? {
            self.standing(
                "item-runner-error",
                FindingId::ItemRunnerError,
                None,
                Status::Standing,
                &serde_json::json!({ "error": error }),
                Some(&format!("the item runner fails: {error}")),
            )?;
        }
        self.sweep(FindingId::ItemRunnerError)
    }

    /// For each live part of an integration epic (`docs/decisions/2026-11-29-epic-integration-branch.md`, points 5 to 7),
    /// each step on its own with its own `tick-error` key, so one failing step never skips or sweeps another's finding:
    /// moves its base to the epic branch once the dependency it started on is done and types the rebase notice into its
    /// pane once, records whether its branch adds a store migration and who holds the epic's one (`epic-migration-second`),
    /// and keeps `epic-merged-early` for a part merged while a dependency was not done. It walks only parts with a base row, so
    /// a plain epic's parts never reach it.
    fn integration_parts(&mut self) -> Result<()> {
        let parts = self.store.live_parts_of_integration_epics()?;
        self.fetch_part_projects(&parts)?;
        self.release_migrations()?;
        for part in parts {
            let steps = [
                ("rebase", self.part_rebase(&part)),
                ("migration", self.part_migration(&part)),
                ("merged-early", self.part_merged_early(&part)),
            ];
            for (step, result) in steps {
                if let Err(error) = result {
                    self.error(
                        &format!("integration-part:{}:{step}", part.name),
                        Some(part.task),
                        &format!("{error:#}"),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Frees the migration slot of each epic whose holder is cancelled, lost, or done with no migration left on the epic
    /// branch itself against the default branch. The branch is read once per epic with a done holder; a read that fails
    /// is recorded and keeps the slot.
    fn release_migrations(&mut self) -> Result<()> {
        let mut clear = BTreeSet::new();
        for (epic, branch, project) in self.store.done_migration_holders()? {
            if !self.fetched.contains(&project) {
                continue;
            }
            let Some((main, folder)) = ProjectName::new(project.as_str())
                .ok()
                .and_then(|name| self.env().config.project(&name))
                .and_then(|config| {
                    config
                        .migrations
                        .clone()
                        .map(|folder| (config.main.clone(), folder))
                })
            else {
                continue;
            };
            match self
                .t
                .branches
                .branch_added_files(Path::new(&main), &branch, &folder)
            {
                Ok(added) if added.is_empty() => {
                    clear.insert(epic);
                }
                Ok(_) => {}
                Err(error) => self.error(
                    &format!("integration-slot:{epic}"),
                    None,
                    &format!("{error:#}"),
                )?,
            }
        }
        self.store.release_epic_migrations(&clear)?;
        Ok(())
    }

    /// Fetches `origin` once for each project with a migrations folder that has a live part or an epic whose migration slot
    /// a done or partial holder keeps, before the slot is released and the parts are checked. A failed fetch is recorded
    /// once for the project and leaves it out of the projects `release_migrations` may judge this tick.
    fn fetch_part_projects(&mut self, parts: &[IntegrationPart]) -> Result<()> {
        let mut projects = BTreeSet::new();
        for part in parts {
            projects.insert(self.store.task(part.task)?.project().to_string());
        }
        for (_, _, project) in self.store.done_migration_holders()? {
            projects.insert(project);
        }
        for name in projects {
            let Some(project) = ProjectName::new(name.as_str())
                .ok()
                .and_then(|project| self.env().config.project(&project))
                .filter(|project| project.migrations.is_some())
            else {
                continue;
            };
            match self.t.branches.fetch(Path::new(&project.main)) {
                Ok(()) => {
                    self.fetched.insert(name);
                }
                Err(error) => self.error(
                    &format!("integration-fetch:{name}"),
                    None,
                    &format!("{error:#}"),
                )?,
            }
        }
        Ok(())
    }

    fn part_rebase(&mut self, part: &IntegrationPart) -> Result<()> {
        let actor = self.actor();
        let moved = part.dep_item.is_some()
            && part.dep_status == Some(ItemStatus::Done)
            && self.store.move_base_to_epic(part.task, actor)?;
        let Some(base) = self
            .store
            .task_base(part.task)?
            .map(|base| base.base_branch)
        else {
            return Ok(());
        };
        if part.notified_base.as_deref() != Some(base.as_str()) {
            let rebased = moved
                || self
                    .store
                    .seconds_since_event(part.task, headwork_store::EVENT_EPIC_REBASE_DUE)?
                    .is_some();
            if rebased {
                self.rebase_notice(part, moved.then_some(part.dep_item).flatten(), &base)?;
            }
        }
        Ok(())
    }

    /// Types the rebase notice into the part's live pane and marks it sent only then; a part with no live pane keeps it pending
    /// for a later tick.
    fn rebase_notice(
        &mut self,
        part: &IntegrationPart,
        dep: Option<i64>,
        base: &str,
    ) -> Result<()> {
        let surface = self
            .store
            .session_of(part.task)?
            .filter(|session| super::park::session_alive(self.env().home, session))
            .and_then(|session| session.host_surface)
            .map(SurfaceId);
        let Some(surface) = surface else {
            return Ok(());
        };
        let merged = dep.map_or_else(|| "its dependency".to_owned(), |dep| format!("#{dep}"));
        let text = format!(
            "headwork: {merged} merged into {base}; rebase onto origin/{base} (git fetch, git rebase) and update your pull \
             request with git push --force-with-lease."
        );
        self.env().host.send_text(&surface, &text)?;
        self.env().host.send_key(&surface, Key::Enter)?;
        self.store.mark_rebase_notified(part.task, base)?;
        Ok(())
    }

    fn part_migration(&mut self, part: &IntegrationPart) -> Result<()> {
        if self.store.is_integration_task(part.task)? {
            return Ok(());
        }
        let task = self.store.task(part.task)?;
        let Some(folder) = self
            .env()
            .config
            .project(task.project())
            .and_then(|project| project.migrations.clone())
        else {
            return Ok(());
        };
        let (Some(worktree), Some(base)) = (&part.worktree, self.store.task_base(part.task)?)
        else {
            return Ok(());
        };
        let added = self
            .t
            .branches
            .added_files(Path::new(worktree), &base.base_branch, &folder)?;
        let adds = !added.is_empty();
        if adds != part.adds_migration {
            self.store.set_adds_migration(part.task, adds)?;
            if !adds {
                self.release_migrations()?;
            }
        }
        let Some(item) = self
            .store
            .backlog_items_of_task(part.task)?
            .first()
            .map(|item| item.id)
        else {
            return Ok(());
        };
        if !adds || task.state == TaskState::Merged {
            return Ok(());
        }
        let holder = self.store.claim_epic_migration(part.epic, item)?;
        if holder != item {
            self.standing(
                &format!("epic-migration-second:{}", part.name),
                FindingId::EpicMigrationSecond,
                Some(part.task),
                Status::Standing,
                &serde_json::json!({ "epic": part.epic, "item": item, "holder": holder, "files": added }),
                Some(&format!(
                    "{} adds a store migration, but epic #{} holds one already (#{holder}): one store migration per epic",
                    part.name, part.epic
                )),
            )?;
        }
        Ok(())
    }

    fn part_merged_early(&mut self, part: &IntegrationPart) -> Result<()> {
        if self.store.task(part.task)?.state != TaskState::Merged {
            return Ok(());
        }
        let mut waiting = Vec::new();
        for item in self.store.backlog_items_of_task(part.task)? {
            for dep in item.deps {
                if self.store.backlog_item(dep)?.draft.status.kind() != ItemStatus::Done {
                    waiting.push(dep);
                }
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        self.standing(
            &format!("epic-merged-early:{}", part.name),
            FindingId::EpicMergedEarly,
            Some(part.task),
            Status::Standing,
            &serde_json::json!({ "epic": part.epic, "dependencies": waiting }),
            Some(&format!(
                "{} merged into its epic branch while its dependencies {waiting:?} were not done",
                part.name
            )),
        )?;
        Ok(())
    }

    /// Copies the store once a day (`docs/store-backup.md`); quiet unless a copy is made or fails.
    fn store_backup(&mut self) -> Result<()> {
        let env = self.env();
        let folder = super::store_backup::folder(env.home, env.config);
        super::store_backup::daily(
            self.store,
            &folder,
            self.actor(),
            super::store_backup::now_ms(),
        )?;
        Ok(())
    }

    /// Applies the safe findings of `backlog refine` once a day, from the digest hour on (`[backlog] refine`,
    /// `docs/backlog.md`, section 20), so the digest that follows lists them as refined for the user.
    fn refine(&mut self) -> Result<()> {
        let env = self.env();
        super::refine::daily(self.store, env).map(drop)
    }

    /// Pushes the "Needs you" digest once a day (`docs/backlog.md`) through the host notification the findings use. A host
    /// that is down sends nothing and logs nothing, so the next tick tries again.
    fn digest(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        let env = self.env();
        let actor = self.actor();
        super::digest::push_due(self.store, env.config, actor, |text| self.notify(text)).map(drop)
    }

    /// Pushes each new line of me-studio's push outbox (`[machine] push_outbox`, `docs/video-flow.md`) to the phone: the
    /// host notification. The cursor is the id of the last line sent, kept as the event `push-outbox-sent`; it moves only
    /// after the host notification went out, so a failure retries that line at the next tick: delivery is at least once, a
    /// line may be told twice, never lost. A missing file is quiet; a host that is down sends nothing and moves nothing.
    fn push_outbox(&mut self) -> Result<()> {
        let env = self.env();
        let Some(path) = env.config.machine.push_outbox.as_deref() else {
            return Ok(());
        };
        if env.config.machine.push == headwork_core::config::PushMode::None || !self.report.host_up
        {
            return Ok(());
        }
        let content = match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => bail!("the push outbox {path} cannot be read: {error}"),
        };
        let last = self
            .store
            .last_event_id_field(headwork_core::video_flow::EVENT_OUTBOX_SENT)?;
        let actor = self.actor();
        for entry in headwork_core::video_flow::new_entries(&content, last.as_deref()) {
            let text = entry.text();
            if let Err(error) = env.host.notify(&text) {
                bail!(
                    "the push of outbox line {} failed: {error}; it is retried by the next tick",
                    entry.id
                );
            }
            self.store.append_event(
                actor,
                None,
                None,
                headwork_core::video_flow::EVENT_OUTBOX_SENT,
                &serde_json::json!({ "id": entry.id, "project": entry.project, "kind": entry.kind, "streak": entry.streak }),
            )?;
        }
        Ok(())
    }

    /// Reports migration notes that wait for this machine; fetches each repository's default branch but never runs a step.
    ///
    /// A repository that failed to fetch or read is a `tick-error` finding with the reason. One whose notes could not be
    /// read keeps its standing findings, since it reported no note at all.
    fn migrations(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let env = self.env();
        let report = super::migrate::report(self.store, env.home, env.config, true)?;
        for error in &report.errors {
            self.error(
                &format!("migrations:{}", error.repo),
                None,
                &error.to_string(),
            )?;
        }
        for entry in report.pending() {
            let address = entry.address();
            self.standing(
                &format!("migration-pending:{address}"),
                FindingId::MigrationPending,
                None,
                Status::Standing,
                &serde_json::json!({ "note": address, "title": entry.title }),
                None,
            )?;
        }
        let unread: Vec<String> = report
            .errors
            .iter()
            .filter(|error| error.unread)
            .map(|error| format!("migration-pending:{}/", error.repo))
            .collect();
        for key in self.store.open_finding_keys(FindingId::MigrationPending)? {
            if unread.iter().any(|prefix| key.starts_with(prefix)) {
                self.seen
                    .entry(FindingId::MigrationPending)
                    .or_default()
                    .push(key);
            }
        }
        self.sweep(FindingId::MigrationPending)
    }

    /// Reads every transcript changed since its last read: the sessions whose hooks did not run, subagents that ran in
    /// the background, and sessions headwork did not start. Unreadable files are logged as `usage-error`.
    fn usage(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let files = super::usage::transcripts(self.env().home.claude_dir());
        let report = super::usage::ingest(self.store, &files, false)?;
        if !report.errors.is_empty() {
            self.store.append_event(
                self.actor(),
                None,
                None,
                super::hook::EVENT_USAGE_ERROR,
                &serde_json::json!({ "errors": report.errors }),
            )?;
        }
        self.report.usage = Some(report);
        let keep_days = self.env().config.usage.keep_days;
        if let Some(rolled) = super::usage::roll_up(self.store, keep_days, self.actor())? {
            self.report.usage_rolled_up = Some(rolled);
        }
        Ok(())
    }

    fn stage(&mut self, name: &str, stage: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if !self.pass.runs(name) {
            return Ok(());
        }
        match stage(self) {
            Ok(()) => Ok(()),
            Err(error) => self.error(&format!("stage:{name}"), None, &format!("{error:#}")),
        }
    }

    /// Climbs the [`ExitMode::Outside`] ladder for a session whose `claude` still runs in a known pane, before the tick
    /// ends it. Returns whether `claude` left on its own; `false` when there was no one to ask or the host is down.
    fn exit_claude(&self, id: TaskId, session: &SessionRow) -> Result<bool> {
        if !self.report.host_up {
            return Ok(false);
        }
        let Some(target) = ExitTarget::of_session(self.env().home, Some(id), session) else {
            return Ok(false);
        };
        Ok(super::exit::ask_one(self.store, self.env(), ExitMode::Outside, &target)?.left())
    }

    /// Starts the dashboard when `[dash] enabled` holds and nothing serves its port: the dashboard is how the user makes,
    /// starts and answers tickets. It opens no browser. A server that does not start is a `tick-error` finding, cleared once
    /// a page is served.
    fn dash(&mut self) -> Result<()> {
        let env = self.env();
        if !env.config.dash.enabled || self.over_sandbox() {
            return Ok(());
        }
        let port = env.config.dash.port;
        if self.t.dash.serving(port) {
            return Ok(());
        }
        if self.t.dash.start(env.home, env.exe, port) {
            let actor = self.actor();
            self.store.append_event(
                actor,
                None,
                None,
                super::dash::EVENT_DASH_STARTED,
                &serde_json::json!({ "port": port }),
            )?;
            return Ok(());
        }
        self.error(
            "dash",
            None,
            &format!(
                "no dashboard serves port {port}, and `headwork dash` did not start; run it by hand"
            ),
        )
    }

    /// Whether the tick runs over a sandbox home, where the stages that reach outside the store (git in a checkout, the
    /// machine's config and migration repositories, the gate slots, the transcripts, starting tasks) are left out.
    const fn over_sandbox(&self) -> bool {
        self.env().home.is_sandbox()
    }

    fn end_processes(&self, task: Option<TaskId>, session: &SessionRow) -> Result<bool> {
        let ended = session_procs::end_all(self.env().home, session)?;
        ended.log(self.store, self.actor(), task, &session.id)?;
        Ok(ended.any)
    }

    fn rules(&mut self) -> Result<()> {
        let env = self.env();
        let files = rules::current(env.home, env.config)?;
        let actor = self.actor();
        self.store.observe_rules(files.hash(), actor)?;
        for (task, session, seen) in self.store.sessions_behind_rules()? {
            let version = self.store.rules_version()?.version;
            self.standing(
                &format!("rules-stale:{session}"),
                FindingId::RulesStale,
                Some(task),
                Status::Standing,
                &serde_json::json!({ "session": session, "seen": seen, "current": version }),
                None,
            )?;
        }
        self.sweep(FindingId::RulesStale)
    }

    fn spawn_timeouts(&mut self) -> Result<()> {
        for id in self.store.tasks_in(TaskState::Spawning)? {
            if self.waiting_on_trust(id)? {
                continue;
            }
            let session = self.store.session_of(id)?;
            let age = match &session {
                Some(session) => self.store.session_clock(&session.id)?.started_age_s,
                None => self.store.task_age_s(id)?,
            };
            if !watch::spawn_timed_out(age, &self.limits) {
                continue;
            }
            let actor = self.actor();
            if self
                .store
                .transition(id, &Trigger::SpawnTimedOut, actor)
                .is_err()
            {
                continue;
            }
            if let Some(session) = &session {
                self.store
                    .set_session_state(&session.id, SessionState::Gone, actor)?;
                if self.enforce {
                    let shape = self.store.task(id)?.shape;
                    self.end_session(id, shape, session)?;
                }
            }
            self.applied(
                FindingId::SpawnTimeout,
                Some(id),
                serde_json::json!({ "after_s": age }),
            )?;
            let name = self.name(id)?;
            self.tell_user(
                FindingId::SpawnTimeout,
                &format!("the tick failed {name}: its session did not start within {age} s."),
            )?;
        }
        Ok(())
    }

    /// A task whose first launch failed on a host timeout, or whose session did not start in time (`spawn-timeout`), may
    /// have had its pane opened all the same, so it is put back in the queue once, after `LAUNCH_RETRY_AFTER_S`, when no
    /// pane for it exists. A pane that exists counts as the attempt
    /// and is told to the user. Resumes (`state_before_park` set) and failures older than `LAUNCH_RETRY_UNTIL_S`
    /// are left alone.
    fn launch_retries(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        for id in self.store.tasks_in(TaskState::Failed)? {
            let task = self.store.task(id)?;
            if task.state_before_park.is_some()
                || self
                    .store
                    .seconds_since_event(id, EVENT_LAUNCH_RETRY)?
                    .is_some()
            {
                continue;
            }
            let failure = match self.store.launch_failure(id)? {
                Some(failure) => failure,
                None => match self.store.spawn_timeout_failure(id)? {
                    Some(failure) => failure,
                    None => continue,
                },
            };
            if !failure.host_timeout
                || !(LAUNCH_RETRY_AFTER_S..=LAUNCH_RETRY_UNTIL_S).contains(&failure.failed_age_s)
            {
                continue;
            }
            let actor = self.actor();
            let name = task.name.to_string();
            if self.pane_exists(&task)? {
                self.store.append_event(
                    actor,
                    Some(id),
                    None,
                    EVENT_LAUNCH_RETRY,
                    &serde_json::json!({ "skipped": "pane exists", "error": failure.error }),
                )?;
                self.applied(
                    FindingId::LaunchRetry,
                    Some(id),
                    serde_json::json!({ "skipped": "pane exists" }),
                )?;
                self.tell_user(FindingId::LaunchRetry, &format!(
                    "a pane for {name} exists though its launch timed out; the tick did not retry it, \
                     someone should look."
                ))?;
                continue;
            }
            match self.store.retry_launch(id, actor, &failure) {
                Ok(LaunchRetry::Requeued { relinked }) => {
                    self.applied(
                        FindingId::LaunchRetry,
                        Some(id),
                        serde_json::json!({ "after_s": failure.failed_age_s, "relinked": relinked }),
                    )?;
                    self.tell_user(
                        FindingId::LaunchRetry,
                        &format!("the tick retried the launch of {name} after a host timeout."),
                    )?;
                }
                Ok(LaunchRetry::ItemRespawned) => {
                    self.applied(
                        FindingId::LaunchRetry,
                        Some(id),
                        serde_json::json!({ "skipped": "item respawned" }),
                    )?;
                    self.tell_user(FindingId::LaunchRetry, &format!(
                        "{name} failed its launch on a host timeout, but its backlog item was respawned since; the tick \
                         did not retry it."
                    ))?;
                }
                Err(error) => self.error(
                    &format!("launch-retry:{id}"),
                    Some(id),
                    &format!("the launch of {name} was not retried: {error}"),
                )?,
            }
        }
        Ok(())
    }

    /// Whether the host holds a pane of the task: its newest session's surface, or any running pane with the task's label.
    fn pane_exists(&self, task: &Task) -> Result<bool> {
        if let Some(session) = self.store.session_of(task.id)?
            && let Some(surface) = session.host_surface.as_deref()
        {
            let workspace = session
                .host_workspace
                .as_deref()
                .filter(|_| !task.shape.is_part())
                .map(|w| WorkspaceId(w.to_owned()));
            if surface_present(
                self.env().host,
                workspace.as_ref(),
                &SurfaceId(surface.to_owned()),
            )? {
                return Ok(true);
            }
        }
        let label = super::label(task);
        Ok(self
            .env()
            .host
            .panes()?
            .iter()
            .any(|pane| pane.running && pane.label == label))
    }

    /// At any hour, with the machine in normal mode, an interrupted task is resumed at most once per 12 h as a crash
    /// resume does, so a lost session does not wait for the user. Only a session found gone is resumed: one the user ended
    /// (its `SessionEnd`) stays as it is. Leads and plain tasks come before parts; a part whose lead is not back is
    /// skipped without a trace and tried again on a later tick. The machine mode is read again before each task, so a
    /// park that starts meanwhile stops the loop.
    fn auto_resumes(&mut self) -> Result<()> {
        if self.over_sandbox()
            || !self.report.host_up
            || !CrashResume::Ask.allows(ResumeOccasion::Tick)
        {
            return Ok(());
        }
        let mut tasks = Vec::new();
        for id in self.store.tasks_by_age(TaskState::Interrupted)? {
            tasks.push(self.store.task(id)?);
        }
        tasks.sort_by_key(|task| task.shape.parent().map(|lead| (lead, task.id)));
        for task in tasks {
            let id = task.id;
            let machine = self.store.machine_mode()?;
            if !super::dispatch::may_dispatch(self.store)? {
                break;
            }
            if !self.lost_not_ended(id)? {
                continue;
            }
            let settled = self
                .store
                .seconds_since_transition_to(id, TaskState::Interrupted)?
                .is_none_or(|age| age >= AUTO_RESUME_SETTLE_S);
            let capped = self
                .store
                .seconds_since_event(id, EVENT_AUTO_RESUME)?
                .is_some_and(|age| age < AUTO_RESUME_CAP_S);
            if !settled || capped {
                continue;
            }
            if self.store.slot_refusal(id)?.is_some() {
                continue;
            }
            let resumed =
                super::resume::resume_interrupted(self.store, self.env(), &task, machine)?;
            let word = match &resumed.outcome {
                TaskOutcome::Skipped { .. } => continue,
                TaskOutcome::Fresh { .. } => "resumed",
                TaskOutcome::Failed { .. } => "failed to resume",
                TaskOutcome::Dropped { .. } => "dropped",
            };
            let detail = serde_json::to_value(&resumed.outcome)?;
            self.store
                .append_event(self.actor(), Some(id), None, EVENT_AUTO_RESUME, &detail)?;
            self.applied(FindingId::AutoResume, Some(id), detail)?;
            self.tell_user(
                FindingId::AutoResume,
                &format!(
                    "the tick {word} {} after its session was lost.",
                    resumed.name
                ),
            )?;
        }
        Ok(())
    }

    /// Whether the task became interrupted because its session was lost (`process-lost`) and that session was not ended by
    /// the user: a `SessionEnd` leaves the session `ended`, a lost one `gone`.
    fn lost_not_ended(&self, id: TaskId) -> Result<bool> {
        Ok(self
            .store
            .trigger_of_transition_to(id, TaskState::Interrupted)?
            .as_deref()
            == Some(
                Trigger::ProcessLost {
                    machine: MachineMode::Normal,
                }
                .name(),
            )
            && self
                .store
                .session_of(id)?
                .is_some_and(|session| session.state == SessionState::Gone))
    }

    fn waiting_on_trust(&self, id: TaskId) -> Result<bool> {
        Ok(self
            .store
            .topic_ask(id, TRUST_TOPIC)?
            .is_some_and(|ask| ask.state.is_waiting()))
    }

    /// A starting session (launched or not, its task still spawning) whose pane shows Claude Code's folder trust
    /// dialog waits on the user, unseen: headwork
    /// trusts every project's main checkout before a session starts, so this is the fallback. The tick raises it as
    /// a `trust` ask, a blocked state on the pane whose buttons answer the dialog, and a notification, and holds back
    /// the spawn timeout meanwhile. Once the dialog is gone the ask is retired; an answer given through the store is
    /// carried out by sending the dialog's key.
    fn trust_prompts(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        for (id, surface) in self.store.live_task_surfaces()? {
            let Some(session) = self.store.session_of(id)? else {
                continue;
            };
            let starting = session.state == SessionState::Starting
                || (session.state == SessionState::Live
                    && self.store.task(id)?.state == TaskState::Spawning);
            let surface = SurfaceId(surface);
            if !starting {
                self.retire_trust_ask(id, &surface)?;
                continue;
            }
            let screen = match self.env().host.read_screen(&surface, 40) {
                Ok(screen) => screen,
                Err(error) => {
                    self.error(
                        &format!("trust-screen:{}", session.id),
                        Some(id),
                        &error.to_string(),
                    )?;
                    continue;
                }
            };
            if !watch::trust_prompt(&screen) {
                self.retire_trust_ask(id, &surface)?;
                continue;
            }
            let ask = self.store.topic_ask(id, TRUST_TOPIC)?;
            if let Some(ask) = &ask
                && let (AskState::Answered, Some(answer)) = (ask.state, ask.answer.as_deref())
            {
                let key = if answer.starts_with("Trust") {
                    '1'
                } else {
                    '2'
                };
                if let Err(error) = self.env().host.send_key(&surface, Key::Char(key)) {
                    self.error(
                        &format!("trust-key:{}", session.id),
                        Some(id),
                        &error.to_string(),
                    )?;
                    continue;
                }
                self.store.set_ask_topic(ask.id, TRUST_DONE)?;
                drop(self.env().host.clear_blocked(&surface));
                continue;
            }
            let name = self.name(id)?;
            let dir = self.env().task_dir(&self.store.task(id)?)?;
            let question = format!(
                "{name} stopped at Claude Code's \"Do you trust this folder?\" prompt for {}. Trust it?",
                slashed(&dir)
            );
            if !ask.as_ref().is_some_and(|ask| ask.state.is_waiting()) {
                let options = [TRUST_FOLDER.to_owned(), DONT_TRUST_FOLDER.to_owned()];
                let actor = self.actor();
                self.store
                    .open_topic_ask(id, TRUST_TOPIC, &question, &options, actor)?;
                let choices = [
                    Choice {
                        id: "trust".to_owned(),
                        label: format!("1 {TRUST_FOLDER}"),
                        key: "1".to_owned(),
                    },
                    Choice {
                        id: "exit".to_owned(),
                        label: format!("2 {DONT_TRUST_FOLDER}"),
                        key: "2".to_owned(),
                    },
                ];
                drop(self.env().host.show_blocked(&surface, &question, &choices));
            }
            self.standing(
                &format!("trust-prompt:{}", session.id),
                FindingId::TrustPrompt,
                Some(id),
                Status::Standing,
                &serde_json::json!({ "dir": slashed(&dir) }),
                Some(&question),
            )?;
        }
        self.sweep(FindingId::TrustPrompt)
    }

    /// Retires a task's waiting `trust` ask and clears its pane's blocked state: the dialog is gone.
    fn retire_trust_ask(&mut self, id: TaskId, surface: &SurfaceId) -> Result<()> {
        if let Some(ask) = self
            .store
            .topic_ask(id, TRUST_TOPIC)?
            .filter(|ask| ask.state.is_waiting())
        {
            let actor = self.actor();
            self.store.supersede_ask(
                ask.id,
                id,
                actor,
                headwork_store::SupersedeReason::QuestionGone,
            )?;
            self.store.set_ask_topic(ask.id, TRUST_DONE)?;
            drop(self.env().host.clear_blocked(surface));
        }
        Ok(())
    }

    fn end_session(
        &self,
        id: TaskId,
        shape: TaskShape<TaskId>,
        session: &SessionRow,
    ) -> Result<()> {
        if self.exit_claude(id, session)?
            && let Some(launcher) = session.launcher()
        {
            super::close::wait_until(LAUNCHER_AFTER_EXIT, || {
                !session_procs::runs(self.env().home, &launcher)
            });
        }
        self.end_processes(Some(id), session)?;
        if let Some(surface) = session.host_surface.as_deref() {
            let workspace = session
                .host_workspace
                .as_deref()
                .map(|w| WorkspaceId(w.to_owned()));
            let surface = SurfaceId(surface.to_owned());
            if self.report.host_up
                && surface_present(self.env().host, workspace.as_ref(), &surface)?
            {
                super::close::close_surface_or_workspace(
                    self.env(),
                    shape,
                    workspace.as_ref(),
                    &surface,
                )?;
            }
        }
        Ok(())
    }

    fn lost_sessions(&mut self) -> Result<()> {
        if self.store.machine_mode()? == MachineMode::Parking {
            return Ok(());
        }
        for state in RUNNING {
            for id in self.store.tasks_in(state)? {
                let Some(session) = self.store.session_of(id)? else {
                    continue;
                };
                let Some(cause) = self.lost_cause(id, &session)? else {
                    continue;
                };
                if !lost::mark(self.store, self.env(), id, &session, cause)? {
                    continue;
                }
                self.applied(
                    FindingId::PaneLost,
                    Some(id),
                    serde_json::json!({ "from": state, "lost": cause.as_str() }),
                )?;
                let name = self.name(id)?;
                self.tell_user(FindingId::PaneLost, &format!(
                    "the tick marked {name} interrupted: its session was lost ({}) while it was {state}.",
                    cause.as_str()
                ))?;
            }
        }
        Ok(())
    }

    fn lost_cause(&self, id: TaskId, session: &SessionRow) -> Result<Option<LostCause>> {
        if let Some(cause) = lost::local_cause(self.env().home, session) {
            return Ok(Some(cause));
        }
        if self.report.host_up
            && let Some(surface) = session.host_surface.as_deref()
        {
            let part = self.store.task(id)?.shape.is_part();
            let workspace = session
                .host_workspace
                .as_deref()
                .filter(|_| !part)
                .map(|w| WorkspaceId(w.to_owned()));
            let surface = SurfaceId(surface.to_owned());
            if !surface_present(self.env().host, workspace.as_ref(), &surface)? {
                return Ok(Some(LostCause::Pane));
            }
        }
        Ok(None)
    }

    fn titles(&self) -> Result<()> {
        if self.report.host_up {
            super::title::reassert(self.store, self.env())?;
        }
        Ok(())
    }

    fn orphan_panes(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        let owned = self.store.owned_surfaces()?;
        for pane in self.env().host.panes()? {
            if !pane.running || owned.iter().any(|s| s == pane.surface.as_str()) {
                continue;
            }
            let Some((project, _)) = pane.label.split_once('/') else {
                continue;
            };
            if self
                .env()
                .config
                .projects
                .keys()
                .all(|name| name.as_str() != project)
            {
                continue;
            }
            self.standing(
                &format!("orphan-pane:{}", pane.surface),
                FindingId::OrphanPane,
                None,
                Status::Standing,
                &serde_json::json!({ "label": pane.label, "surface": pane.surface.as_str() }),
                Some(&format!(
                    "Pane {} belongs to no task: adopt or close it",
                    pane.label
                )),
            )?;
        }
        self.sweep(FindingId::OrphanPane)
    }

    fn pull_requests(&mut self) -> Result<()> {
        for id in self.store.tasks_in(TaskState::Closing)? {
            let task = self.store.task(id)?;
            if !task.in_main {
                self.name_items(&task)?;
            }
        }
        for state in [TaskState::Working, TaskState::InReview, TaskState::Merged] {
            for id in self.store.tasks_in(state)? {
                let task = self.store.task(id)?;
                if task.in_main {
                    continue;
                }
                if let Err(error) = self.reconcile_pr(&task) {
                    self.error(
                        &format!("pr:{}", task.name),
                        Some(id),
                        &format!("{error:#}"),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn pr_comments(&mut self) -> Result<()> {
        let config = &self.env().config.pr_comments;
        let polled = super::pr_comments::poll(self.store, self.t.git, config, self.actor())?;
        for failure in polled.failures {
            self.error(&failure.key, failure.task, &failure.message)?;
        }
        let env = self.env();
        let actor = self.actor();
        let typed = super::pr_comments::type_new(self.store, env, actor)?;
        for failure in typed.failures {
            self.error(&failure.key, failure.task, &failure.message)?;
        }
        if self.over_sandbox() || !self.report.host_up {
            return Ok(());
        }
        let config = &env.config.pr_comments;
        let relaunched = super::pr_comments::relaunch_ended(self.store, env, config, actor)?;
        for failure in relaunched.failures {
            self.error(&failure.key, failure.task, &failure.message)?;
        }
        let followed = super::pr_comments::follow_up(self.store, env, self.t.git, actor)?;
        for failure in followed.failures {
            self.error(&failure.key, failure.task, &failure.message)?;
        }
        Ok(())
    }

    fn reconcile_pr(&mut self, task: &Task) -> Result<()> {
        let env = self.env();
        let git = self.t.git;
        let found = super::prs::lookup(self.store, env, git, task)?;
        let end = found.end();
        let Some(pr) = found.deciding() else {
            return Ok(());
        };
        let project = env.project(task)?;
        let repo_allowed = project
            .allowed_repos
            .iter()
            .any(|repo| repo.as_str().eq_ignore_ascii_case(&pr.repo));
        let policy = project.merge;
        let actor = self.actor();
        let mut state = task.state;
        let detail = serde_json::json!({ "url": pr.url, "number": pr.number });
        let opens = matches!(
            (state, end),
            (TaskState::Working, PrEnd::Open | PrEnd::Merged) | (TaskState::Merged, PrEnd::Open)
        );
        if opens {
            if self
                .store
                .transition(task.id, &Trigger::ReviewOpened { repo_allowed }, actor)
                .is_err()
            {
                return Ok(());
            }
            state = TaskState::InReview;
            if end == PrEnd::Open {
                self.applied(FindingId::PrOpened, Some(task.id), detail.clone())?;
            }
        }
        let merged = Trigger::Merged {
            source: MergeSource::GitHost,
            policy,
        };
        let moved = match (state, end) {
            (TaskState::InReview, PrEnd::Merged) => self
                .store
                .transition(task.id, &merged, actor)
                .is_ok()
                .then_some(FindingId::PrMerged),
            (TaskState::InReview, PrEnd::Closed) => self
                .store
                .transition(task.id, &Trigger::ChangesRequested, actor)
                .is_ok()
                .then_some(FindingId::PrClosed),
            _ => None,
        };
        if let Some(rule) = moved {
            self.applied(rule, Some(task.id), detail)?;
        }
        if end == PrEnd::Merged {
            self.name_items(task)?;
        }
        Ok(())
    }

    fn name_items(&mut self, task: &Task) -> Result<()> {
        let env = self.env();
        let git = self.t.git;
        if let Err(error) = super::pr_items::close_named_of_task(self.store, env, git, task) {
            self.error(
                &format!("pr-items:{}", task.name),
                Some(task.id),
                &format!("{error:#}"),
            )?;
        }
        Ok(())
    }

    fn close_facts(&self, task: &Task, cause: CloseCause) -> Result<CloseFacts> {
        let id = task.id;
        Ok(CloseFacts {
            cause,
            open_ask: self.store.has_waiting_ask(id)?,
            running_job: super::jobs::has_running_job(self.store, id)?,
            report_sent: self.store.report_sent(id)?,
            live_parts: self.store.live_parts(id)?,
            analysis_unfinished: super::analysis::unfinished(self.store, self.env(), id)?,
            go: super::close::close_go(self.store, self.env().config, task, true)?,
        })
    }

    fn merged_grace(&mut self) -> Result<()> {
        for id in self.store.tasks_in(TaskState::Merged)? {
            let task = self.store.task(id)?;
            let age = self.store.task_age_s(id)?;
            let session = match self.store.session_of(id)? {
                Some(session)
                    if matches!(session.state, SessionState::Starting | SessionState::Live) =>
                {
                    let clock = self.store.session_clock(&session.id)?;
                    MergedSession::Live {
                        idle_s: clock.idle_age_s,
                        tool_in_flight: clock.tool_in_flight,
                    }
                }
                Some(_) | None => MergedSession::Gone,
            };
            if task.keep || !watch::merged_grace_over(age, session, &self.limits) {
                continue;
            }
            let mut facts = self.close_facts(&task, CloseCause::GraceElapsed)?;
            let key = format!("merged-grace:{}", task.name);
            if !TickStage::MergedGrace.acts(self.enforce) {
                let ready = headwork_core::apply(&task.snapshot(), &Trigger::Close(facts)).is_ok();
                if ready {
                    self.standing(
                        &key,
                        FindingId::MergedGrace,
                        Some(id),
                        Status::Shadow,
                        &serde_json::json!({ "would": "close", "age_s": age }),
                        None,
                    )?;
                }
                continue;
            }
            let only_report_missing = !facts.report_sent
                && headwork_core::apply(
                    &task.snapshot(),
                    &Trigger::Close(CloseFacts {
                        report_sent: true,
                        ..facts
                    }),
                )
                .is_ok();
            if only_report_missing {
                if let Err(error) = self.report_from_pr(&task) {
                    self.error(
                        &format!("merged-grace-report:{}", task.name),
                        Some(id),
                        &format!("{error:#}"),
                    )?;
                    continue;
                }
                facts.report_sent = true;
            }
            let actor = self.actor();
            if self
                .store
                .transition(id, &Trigger::Close(facts), actor)
                .is_err()
            {
                continue;
            }
            drop(super::close::note_auto_close(self.store, self.env(), &task));
            if let Some(session) = self.store.session_of(id)?
                && !self.exit_claude(id, &session)?
                && let Some(target) = session.claude().or_else(|| session.launcher())
            {
                match session_procs::end(self.env().home, &[target]) {
                    Ok(ended) => ended.log(self.store, actor, Some(id), &session.id)?,
                    Err(error) => self.error(
                        &format!("merged-grace-kill:{}", task.name),
                        Some(id),
                        &format!("{error:#}"),
                    )?,
                }
            }
            self.applied(
                FindingId::MergedGrace,
                Some(id),
                serde_json::json!({ "age_s": age }),
            )?;
            self.tell_user(FindingId::MergedGrace, &format!(
                "the tick began closing {} after its pull request merged and the grace ran out.",
                task.name
            ))?;
        }
        self.sweep(FindingId::MergedGrace)
    }

    /// Stores the merged pull request's title, body and commit messages as the ticket's `report` output of a task that
    /// merged without reporting, so the grace close has an outcome to keep.
    fn report_from_pr(&mut self, task: &Task) -> Result<()> {
        let merged = PullState::Merged.as_str();
        let pr = self
            .store
            .recorded_prs(task.id)?
            .into_iter()
            .rev()
            .find(|pr| pr.state == merged)
            .ok_or_else(|| anyhow::anyhow!("no merged pull request is recorded for the task"))?;
        let text = self.t.git.pr_text_by_url(&pr.url)?;
        let item = super::outputs::item_of(self.store, task, None)?;
        let title = format!("Merged pull request #{} (written by the tick)", pr.number);
        let body = format!("{}\n\n{text}", pr.url);
        let created_by = self.actor().to_string();
        super::outputs::add(
            self.store,
            self.env(),
            &super::outputs::OutputRequest {
                item_id: item,
                task_id: Some(task.id.0),
                kind: headwork_core::backlog::OutputKind::Report,
                title: &title,
                body: Some(&body),
                path: None,
                url: Some(&pr.url),
                meta: None,
                created_by: &created_by,
                replaces: headwork_store::Replaces::ByKind,
            },
        )?;
        Ok(())
    }

    /// Raises the standing finding `merged-idle` for each task whose pull request merged more than `[watch]
    /// merged_idle_min` minutes ago and that is still open, with the reasons the merged-grace close did not take it.
    fn merged_idle(&mut self) -> Result<()> {
        for id in self.store.tasks_in(TaskState::Merged)? {
            let age = self.store.merged_age_s(id)?;
            if age < self.limits.merged_idle {
                continue;
            }
            let task = self.store.task(id)?;
            let facts = self.close_facts(&task, CloseCause::GraceElapsed)?;
            let reasons = if task.keep {
                "keep".to_owned()
            } else {
                merged_idle_reason(
                    TickStage::MergedGrace.acts(self.enforce),
                    headwork_core::apply(&task.snapshot(), &Trigger::Close(facts))
                        .err()
                        .map(|refusal| refusal.to_string()),
                )
            };
            let text = format!(
                "{} merged {} min ago and is still open ({reasons})",
                task.name,
                age / 60
            );
            self.standing(
                &format!("merged-idle:{}", task.name),
                FindingId::MergedIdle,
                Some(id),
                Status::Standing,
                &serde_json::json!({ "age_s": age, "why": reasons }),
                Some(&text),
            )?;
        }
        self.sweep(FindingId::MergedIdle)
    }

    fn closing(&mut self) -> Result<()> {
        let actor = self.actor();
        if self.enforce {
            let dropped = self.store.tasks_in(TaskState::Dropped)?;
            let mut parts_first = Vec::with_capacity(dropped.len());
            for id in dropped {
                parts_first.push((!self.store.task(id)?.shape.is_part(), id));
            }
            parts_first.sort();
            for (_, id) in parts_first {
                if self
                    .store
                    .transition(id, &Trigger::BeginClosing, actor)
                    .is_ok()
                {
                    self.applied(
                        FindingId::LeftoverProcess,
                        Some(id),
                        serde_json::json!({ "dropped": true }),
                    )?;
                }
            }
        }
        for id in self.store.tasks_in(TaskState::Closing)? {
            self.close_one(id)?;
        }
        self.sweep(FindingId::LeftoverProcess)
    }

    fn close_one(&mut self, id: TaskId) -> Result<()> {
        let session = self.store.session_of(id)?;
        let alive = session
            .as_ref()
            .is_some_and(|session| session_procs::any_runs(self.env().home, session));
        if alive {
            let age = self.store.task_age_s(id)?;
            if age < self.limits.closing_grace {
                return Ok(());
            }
            if let Some(session) = session.filter(|_| TickStage::ClosingSession.acts(self.enforce))
            {
                let exited = self.exit_claude(id, &session)?;
                if exited && let Some(launcher) = session.launcher() {
                    super::close::wait_until(LAUNCHER_AFTER_EXIT, || {
                        !session_procs::runs(self.env().home, &launcher)
                    });
                }
                self.end_processes(Some(id), &session)?;
                let detail = serde_json::json!({ "closing_for_s": age, "exited": exited });
                return self.applied(FindingId::LeftoverProcess, Some(id), detail);
            }
            let key = format!("leftover:{}", self.name(id)?);
            let shadow = serde_json::json!({ "would": "end processes", "closing_for_s": age });
            return self
                .standing(
                    &key,
                    FindingId::LeftoverProcess,
                    Some(id),
                    Status::Shadow,
                    &shadow,
                    None,
                )
                .map(drop);
        }
        carry_out_worktree_answer(self.store, self.env(), id)?;
        let report = finish(self.store, self.env(), id)?;
        if report.pending.is_some() && self.settle_worktree(id)? {
            finish(self.store, self.env(), id)?;
        }
        Ok(())
    }

    /// Parts that lost their lead (`orphan-part`) and parts whose tab the user moved out of the lead's workspace
    /// (`stray-tab`). Both are reported, never acted on: headwork does not move a tab back.
    fn parts(&mut self) -> Result<()> {
        for state in TaskState::ALL {
            if matches!(state, TaskState::Closing | TaskState::Closed) {
                continue;
            }
            for id in self.store.tasks_in(*state)? {
                let part = self.store.task(id)?;
                let TaskShape::Part { parent } = part.shape else {
                    continue;
                };
                let lead = self.store.task(parent)?;
                if headwork_core::lead::orphaned(part.state, lead.state) {
                    self.standing(
                        &format!("orphan-part:{}", part.name),
                        FindingId::OrphanPart,
                        Some(id),
                        Status::Standing,
                        &serde_json::json!({ "lead": lead.name.to_string(), "lead_state": lead.state }),
                        Some(&format!(
                            "Part {} is still open while its lead {} is {}: close or drop it",
                            part.name, lead.name, lead.state
                        )),
                    )?;
                }
                if self.report.host_up && RUNNING.contains(&part.state) {
                    self.stray_tab(&part, parent)?;
                }
            }
        }
        self.sweep(FindingId::OrphanPart)?;
        self.sweep(FindingId::StrayTab)
    }

    /// Replaces the reviewer part of an open review once when it died or went silent, and fails the review the second time
    /// (`docs/review-flows.md`, "When the reviewer part dies"). A failed review of a lead that is still open stands as
    /// `review-failed` until the lead gets a newer review or ends.
    fn reviews(&mut self) -> Result<()> {
        let env = self.env();
        let watched = super::review_watch::watch(self.store, env, self.enforce)?;
        for (id, error) in &watched.errors {
            self.error(&format!("review-watch:{id}"), None, error)?;
        }
        for action in watched.actions {
            let detail = serde_json::json!({
                "review": action.review.id,
                "part": action.part.name.to_string(),
                "cause": action.cause.phrase(),
            });
            match &action.outcome {
                super::review_watch::Outcome::Respawned { part } => {
                    let mut detail = detail;
                    detail["new_part"] = serde_json::json!(part);
                    self.applied(FindingId::ReviewRespawned, Some(action.lead.id), detail)?;
                }
                super::review_watch::Outcome::Failed { error } => {
                    let text = super::review_watch::failed_notice(&action);
                    let mut detail = detail;
                    detail["message"] = serde_json::json!(text);
                    detail["respawn_error"] = serde_json::json!(error);
                    self.applied(FindingId::ReviewFailed, Some(action.lead.id), detail)?;
                    self.tell_lead(&action.lead, &text);
                }
                super::review_watch::Outcome::Stalled => {
                    let rule = if action.review.respawns == 0 {
                        FindingId::ReviewRespawned
                    } else {
                        FindingId::ReviewFailed
                    };
                    self.report.lines.push(Line {
                        rule,
                        task: Some(action.lead.name.to_string()),
                        status: Status::Shadow,
                        detail: detail.to_string(),
                    });
                }
            }
        }
        self.asking_reviews(env)?;
        self.review_leftovers(env)?;
        for review in self.store.failed_reviews()? {
            let lead = self.store.task(review.task_id)?;
            if matches!(
                lead.state,
                TaskState::Closing | TaskState::Closed | TaskState::Dropped
            ) || self
                .store
                .reviews_of(lead.id)?
                .last()
                .is_none_or(|last| last.id != review.id)
            {
                continue;
            }
            self.standing(
                &format!("review-failed:{}", review.id),
                FindingId::ReviewFailed,
                Some(lead.id),
                Status::Standing,
                &serde_json::json!({ "review": review.id, "lead": lead.name.to_string() }),
                Some(&format!(
                    "Review {} of {} failed: its reviewer part died and could not be brought back. Ask for a new review \
                     or go on without one",
                    review.id, lead.name
                )),
            )?;
        }
        self.sweep(FindingId::ReviewFailed)
    }

    /// Closes the reviewer parts of finished reviews that did not close themselves, and starts or cancels the reviews left
    /// `requested` too long, so neither holds the lead's `done` (`review_leftovers`).
    fn review_leftovers(&mut self, env: &Env<'_>) -> Result<()> {
        let leftovers = super::review_leftovers::tidy(self.store, env)?;
        for (id, error) in &leftovers.errors {
            self.error(&format!("review-leftovers:{id}"), None, error)?;
        }
        for closed in leftovers.closed {
            let text = closed.notice();
            let detail = serde_json::json!({
                "review": closed.review.id,
                "part": closed.part.name.to_string(),
                "message": text,
            });
            self.applied(FindingId::ReviewPartClosed, Some(closed.lead.id), detail)?;
            self.tell_lead(&closed.lead, &text);
        }
        for action in leftovers.unstarted {
            let text = action.notice();
            let mut detail = serde_json::json!({ "review": action.review.id, "message": text });
            match &action.outcome {
                super::review_leftovers::Unstarted::Started { part } => {
                    detail["started"] = serde_json::json!(part);
                }
                super::review_leftovers::Unstarted::Cancelled { why } => {
                    detail["cancelled"] = serde_json::json!(why);
                }
            }
            self.applied(FindingId::ReviewNeverStarted, Some(action.lead.id), detail)?;
            self.tell_lead(&action.lead, &text);
        }
        Ok(())
    }

    /// Settles every review an older build left in `asking`, on every tick and whatever `[hooks] enforce` says: disputes
    /// no longer ask the user, so each asked finding is kept, one finding at a time so the digest can list it.
    fn asking_reviews(&mut self, env: &Env<'_>) -> Result<()> {
        let watched = super::review_watch::settle_asking(self.store, env)?;
        for (id, error) in &watched.errors {
            self.error(&format!("review-asking:{id}"), None, error)?;
        }
        for settled in watched.settled {
            if let Some(surface) = self
                .store
                .session_of(settled.part.id)?
                .and_then(|session| session.host_surface)
                .filter(|_| self.report.host_up)
            {
                drop(env.host.clear_blocked(&SurfaceId(surface)));
            }
            for finding in &settled.findings {
                let detail = serde_json::json!({
                    "review": settled.review.id,
                    "finding": finding.id,
                    "summary": finding.summary,
                    "fallback": UnsettledFallback::Keep.as_str(),
                });
                self.report.lines.push(Line {
                    rule: FindingId::ReviewUnsettled,
                    task: Some(settled.lead.name.to_string()),
                    status: Status::Applied,
                    detail: detail.to_string(),
                });
            }
            if !settled.kept.is_empty() {
                let list: Vec<String> = settled
                    .kept
                    .iter()
                    .map(|finding| {
                        finding
                            .note
                            .as_deref()
                            .filter(|note| !note.trim().is_empty())
                            .map_or_else(
                                || format!("{} ({})", finding.id, finding.summary),
                                |note| {
                                    format!("{} ({}; note: {note})", finding.id, finding.summary)
                                },
                            )
                    })
                    .collect();
                self.tell_lead(
                    &settled.lead,
                    &format!(
                        concat!(
                            "headwork: disputes no longer ask the user, so review {} moved on and these finding(s) wait ",
                            "on you: {}. Fix each (a kept one may not be disputed again) and answer with `review_resolve`."
                        ),
                        settled.review.id,
                        list.join(", ")
                    ),
                );
            }
        }
        Ok(())
    }

    fn tell_lead(&self, lead: &Task, text: &str) {
        if self.report.host_up {
            super::review_reopen::type_line(self.store, self.env(), lead, text);
        }
    }

    fn stray_tab(&mut self, part: &Task, lead: TaskId) -> Result<()> {
        let Some(surface) = self
            .store
            .session_of(part.id)?
            .and_then(|session| session.host_surface)
            .map(SurfaceId)
        else {
            return Ok(());
        };
        let Ok(workspace) = super::place::lead_workspace(self.store, self.env(), lead) else {
            return Ok(());
        };
        let host = self.env().host;
        if host.surfaces(&workspace)?.contains(&surface) || !surface_present(host, None, &surface)?
        {
            return Ok(());
        }
        let lead_name = self.name(lead)?;
        self.standing(
            &format!("stray-tab:{}", part.name),
            FindingId::StrayTab,
            Some(part.id),
            Status::Standing,
            &serde_json::json!({
                "surface": surface.as_str(),
                "lead": lead_name,
                "workspace": workspace.as_str(),
            }),
            Some(&format!(
                "The tab of part {} is outside its lead's workspace {lead_name}; headwork does not move it back",
                part.name
            )),
        )
        .map(drop)
    }

    /// Decides the keep-or-delete question of a worktree whose removal needs a decision, without asking anyone: a branch
    /// the main checkout (or its upstream) contains, with nothing uncommitted, is deleted; any other worktree is tagged
    /// `backup/<slug>`, kept, and raised as a finding. Returns whether the worktree's fate is now settled.
    fn settle_worktree(&mut self, id: TaskId) -> Result<bool> {
        if self.over_sandbox() {
            return Ok(false);
        }
        let Some(status) = removal_status(self.store, id)? else {
            return Ok(false);
        };
        if status.decision != RemovalDecision::Ask
            || self.store.topic_ask(id, WORKTREE_TOPIC)?.is_some()
        {
            return Ok(false);
        }
        let task = self.store.task(id)?;
        let path = PathBuf::from(&status.worktree.path);
        let branch = status.worktree.branch.clone();
        let error = status.attempts.last_error.clone().unwrap_or_default();
        let worktrees = self.env().worktrees(&task)?;
        let exists = path.is_dir();
        let dirty = exists && worktrees.is_dirty(&path)?;
        let merged = worktrees.is_merged(&branch)?;
        if merged && !dirty {
            let end = remove_worktree(self.store, self.env(), id, RemovalMode::Delete)?;
            if matches!(end, WorktreeEnd::Removed | WorktreeEnd::NoWorktree) {
                self.applied(
                    FindingId::WorktreeRefused,
                    Some(id),
                    serde_json::json!({ "decided": "deleted", "branch": branch, "error": error }),
                )?;
                return Ok(true);
            }
        }
        let tag = if exists {
            let name = format!("backup/{}", task.slug().as_str());
            worktrees.backup_tag(&name, &branch).ok()
        } else {
            None
        };
        let why = if dirty {
            "it holds uncommitted changes"
        } else if merged {
            "it could not be deleted"
        } else {
            "its branch is not merged"
        };
        let actor = self.actor();
        self.store.set_worktree_state(id, "kept", actor)?;
        let detail = serde_json::json!({
            "decided": "kept",
            "why": why,
            "branch": branch,
            "path": status.worktree.path,
            "backup_tag": tag,
            "error": error,
        });
        self.store
            .append_event(actor, Some(id), None, "worktree-kept", &detail)?;
        let name = self.name(id)?;
        self.standing(
            &format!("worktree-kept:{name}"),
            FindingId::WorktreeRefused,
            Some(id),
            Status::Applied,
            &detail,
            None,
        )?;
        Ok(true)
    }

    fn live_dirs(&self) -> Result<Vec<(PathBuf, Task)>> {
        let mut out = Vec::new();
        for state in [
            TaskState::Spawning,
            TaskState::Closing,
            TaskState::Failed,
            TaskState::Interrupted,
        ]
        .into_iter()
        .chain(RUNNING)
        {
            for id in self.store.tasks_in(state)? {
                let task = self.store.task(id)?;
                if !task.in_main {
                    out.push((self.env().task_dir(&task)?, task));
                }
            }
        }
        Ok(out)
    }

    fn gates(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let env = self.env();
        let gates = env.config.gates.clone();
        let dir = super::gate::gate_dir(env.home, &gates).filter(|dir| dir.is_dir());
        if let Some(dir) = dir {
            let slots = headwork_adapters::gate::Slots::new(dir);
            for &class in GateClass::ALL {
                self.reap_gate(&slots, class)?;
            }
            for view in slots.read_all(&gates) {
                self.watch_gate(&view, &gates)?;
            }
        }
        self.sweep(FindingId::GateHeldLong)?;
        self.sweep(FindingId::GateStarved)
    }

    fn reap_gate(
        &mut self,
        slots: &headwork_adapters::gate::Slots,
        class: GateClass,
    ) -> Result<()> {
        let reaping = slots.reap(class);
        for gone in reaping.reaped {
            let owner = gone.owner.unwrap_or_default();
            let task = self.known_task(&owner);
            let data = serde_json::json!({
                "class": class,
                "path": slashed(&gone.path),
                "waiter": gone.waiter,
                "pid": owner.pid,
                "task": owner.task,
                "command": owner.command,
            });
            let actor = self.actor();
            self.store
                .append_event(actor, task, None, EVENT_GATE_REAPED, &data)?;
        }
        reaping.error.map_or(Ok(()), |error| {
            self.error(&format!("gate:{class}"), None, &error.to_string())
        })
    }

    fn known_task(&self, owner: &Owner) -> Option<TaskId> {
        owner
            .task_id
            .map(TaskId)
            .filter(|id| self.store.task(*id).is_ok())
    }

    fn watch_gate(
        &mut self,
        view: &headwork_adapters::gate::ClassView,
        gates: &headwork_core::config::GatesConfig,
    ) -> Result<()> {
        let class = view.class;
        if class == GateClass::Cpu {
            for holder in view.live_holders().filter(|h| !h.legacy) {
                if !lasted_minutes(holder.age_s, gates.held_long_min) {
                    continue;
                }
                let owner = holder.owner.clone().unwrap_or_default();
                let line = holder.line();
                let key = format!(
                    "gate-held-long:{class}:{}:{}:{}",
                    holder.slot,
                    owner.pid,
                    owner.epoch.unwrap_or_default()
                );
                let task = self.known_task(&owner);
                let detail = serde_json::json!({
                    "class": class, "slot": holder.slot, "pid": owner.pid, "task": owner.task,
                    "command": owner.command, "held_s": holder.age_s,
                });
                let notice = format!("The {class} gate has been held for {line}");
                self.standing(
                    &key,
                    FindingId::GateHeldLong,
                    task,
                    Status::Standing,
                    &detail,
                    Some(&notice),
                )?;
            }
        }
        for waiter in view.live_waiters() {
            if !lasted_minutes(waiter.age_s, gates.starved_min) {
                continue;
            }
            let owner = waiter.owner.clone().unwrap_or_default();
            let key = format!(
                "gate-starved:{class}:{}:{}",
                waiter.pid,
                owner.epoch.unwrap_or_default()
            );
            let task = self.known_task(&owner);
            let detail = serde_json::json!({
                "class": class, "pid": waiter.pid, "task": owner.task,
                "command": owner.command, "waited_s": waiter.age_s,
            });
            let notice = format!(
                "{} has waited {} for a {class} slot",
                if owner.task.is_empty() {
                    owner.command.as_str()
                } else {
                    owner.task.as_str()
                },
                headwork_core::gate::held_for(waiter.age_s)
            );
            self.standing(
                &key,
                FindingId::GateStarved,
                task,
                Status::Standing,
                &detail,
                Some(&notice),
            )?;
        }
        Ok(())
    }

    fn disks(&mut self) -> Result<()> {
        let env = self.env();
        let mut paths = vec![
            env.home.root().to_path_buf(),
            self.t.temp.to_path_buf(),
            env.home.expand("~/.claude"),
        ];
        paths.extend(
            env.config
                .projects
                .values()
                .map(|p| env.home.expand(&p.main)),
        );
        paths.extend(self.live_dirs()?.into_iter().map(|(dir, _)| dir));
        let mut volumes: BTreeMap<String, PathBuf> = BTreeMap::new();
        for path in paths.into_iter().filter(|p| p.exists()) {
            volumes.entry(volume_of(&path)).or_insert(path);
        }
        for (volume, path) in volumes {
            match self.t.disks.free_bytes(&path) {
                Ok(free) => self.disk_level(&volume, free)?,
                Err(error) => self.error(&format!("disk:{volume}"), None, &error.to_string())?,
            }
        }
        self.report.queue_paused = !self.stopped.is_empty();
        self.sweep(FindingId::DiskWarn)?;
        self.sweep(FindingId::DiskStop)
    }

    fn disk_level(&mut self, volume: &str, free: u64) -> Result<()> {
        let gb = free / (1024 * 1024 * 1024);
        let detail = serde_json::json!({ "volume": volume, "free_gb": gb });
        match watch::disk_level(free, &self.limits) {
            DiskLevel::Ok => {}
            DiskLevel::Warn => {
                let notice = format!("Disk {volume} has {gb} GB left");
                self.standing(
                    &format!("disk-warn:{volume}"),
                    FindingId::DiskWarn,
                    None,
                    Status::Standing,
                    &detail,
                    Some(&notice),
                )?;
            }
            DiskLevel::Stop => {
                let notice = format!("Disk {volume} has {gb} GB left: the queue is paused");
                self.standing(
                    &format!("disk-stop:{volume}"),
                    FindingId::DiskStop,
                    None,
                    Status::Standing,
                    &detail,
                    Some(&notice),
                )?;
                self.stopped.push(volume.to_owned());
            }
        }
        Ok(())
    }

    /// Finds what ended sessions left running and orphaned idle `tail` and `bash` (`headwork reap`). Under `hooks.enforce`
    /// it ends them and tells each as an applied `reap-stray` finding; otherwise each stands as a shadow finding
    /// `reap-stray:<pid>` and nothing is ended.
    fn reap(&mut self) -> Result<()> {
        if self.over_sandbox() {
            return Ok(());
        }
        let (procs, shells_known) = self.t.slots.snapshot();
        let options = super::reap::ReapOptions {
            dry_run: !self.enforce,
        };
        let report =
            super::reap::reap_snapshot(self.store, self.env(), options, &procs, shells_known)?;
        for reaped in report.ended {
            let detail = serde_json::json!({
                "pid": reaped.pid,
                "image": reaped.image,
                "why": reaped.why,
                "outcome": reaped.outcome,
            });
            match reaped.outcome {
                super::reap::Outcome::WouldEnd => {
                    self.standing(
                        &format!("reap-stray:{}", reaped.pid),
                        FindingId::ReapStray,
                        None,
                        Status::Shadow,
                        &detail,
                        None,
                    )?;
                }
                super::reap::Outcome::Ended => {
                    self.applied(FindingId::ReapStray, None, detail)?;
                }
                super::reap::Outcome::Gone => {}
                super::reap::Outcome::Failed { error } => {
                    self.error(&format!("reap:{}", reaped.pid), None, &error)?;
                }
            }
        }
        self.sweep(FindingId::ReapStray)
    }

    fn runaway(&mut self) -> Result<()> {
        let dirs = self.live_dirs()?;
        let mut roots: Vec<PathBuf> = self
            .env()
            .config
            .watch
            .roots
            .iter()
            .map(|root| {
                self.env()
                    .home
                    .expand(&root.replace("{temp}", &slashed(self.t.temp)))
            })
            .chain(dirs.iter().map(|(dir, _)| dir.clone()))
            .filter(|root| root.is_dir())
            .collect();
        roots.sort();
        roots.dedup();
        let before = self.store.file_samples()?;
        let elapsed = self
            .store
            .last_tick_age_s()?
            .unwrap_or(watch::MIN_INTERVAL_S);
        let mut after = BTreeMap::new();
        for root in &roots {
            for (path, size) in large_files(root, self.limits.sample_floor()) {
                after.insert(slashed(&path), size);
            }
        }
        for (path, size) in &after {
            let Some(why) = watch::runaway(*size, before.get(path).copied(), elapsed, &self.limits)
            else {
                continue;
            };
            self.runaway_file(path, why, &dirs)?;
        }
        self.store.replace_file_samples(&after)?;
        self.sweep(FindingId::Runaway)
    }

    fn runaway_file(&mut self, path: &str, why: Runaway, dirs: &[(PathBuf, Task)]) -> Result<()> {
        let lower = path.to_lowercase();
        let owner = dirs.iter().find(|(dir, _)| {
            let dir = slashed(dir).to_lowercase();
            lower.starts_with(&format!("{}/", dir.trim_end_matches('/')))
        });
        let volume_stopped = self.stopped.contains(&volume_of(Path::new(path)));
        let (live, task) = owner.map_or((false, None), |(_, task)| {
            (
                RUNNING.contains(&task.state) || task.state == TaskState::Spawning,
                Some(task.clone()),
            )
        });
        let wants_end = task.is_some() && (!live || volume_stopped);
        let (status, ended) = match (&task, wants_end, self.enforce) {
            (Some(task), true, true) => match self.store.session_of(task.id)? {
                Some(session) => (
                    Status::Applied,
                    self.end_processes(Some(task.id), &session)?,
                ),
                None => (Status::Standing, false),
            },
            (Some(_), true, false) => (Status::Shadow, false),
            _ => (Status::Standing, false),
        };
        let (kind, bytes) = match why {
            Runaway::Growth(bytes) => ("growth", bytes),
            Runaway::Size(bytes) => ("size", bytes),
        };
        let detail = serde_json::json!({
            "path": path, "kind": kind, "bytes": bytes, "ended_processes": ended,
            "task": task.as_ref().map(|t| t.name.to_string()),
        });
        let notice = format!(
            "Runaway file {path}: {kind} of {} MB",
            bytes / (1024 * 1024)
        );
        self.standing(
            &format!("runaway:{path}"),
            FindingId::Runaway,
            task.as_ref().map(|t| t.id),
            status,
            &detail,
            Some(&notice),
        )
        .map(drop)
    }

    fn stuck(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        let snapshot = std::cell::OnceCell::new();
        let slots = self.t.slots;
        let procs = || snapshot.get_or_init(|| slots.processes()).clone();
        for state in [
            TaskState::Working,
            TaskState::InReview,
            TaskState::Merged,
            TaskState::Closing,
        ] {
            let idle_free = watch::idle_free_after(state, &self.limits);
            let parks_idle = watch::idle_park_after(state, &self.limits).is_some();
            let frees_slot = idle_free.is_some() || parks_idle;
            let after = idle_free.unwrap_or(self.limits.stuck_after);
            for id in self.store.tasks_in(state)? {
                let Some(session) = self.store.session_of(id)? else {
                    continue;
                };
                if session.state != SessionState::Live {
                    continue;
                }
                if !frees_slot {
                    self.unmark_idle(&session.id)?;
                }
                let clock = self.store.session_clock(&session.id)?;
                let quiet = watch::stuck_after(clock.idle_age_s, clock.tool_in_flight, None, after);
                let Some(surface) = session
                    .host_surface
                    .as_deref()
                    .filter(|_| quiet != Stuck::No)
                else {
                    self.store.clear_screen_sample(&session.id)?;
                    if frees_slot {
                        self.unmark_idle(&session.id)?;
                    }
                    self.hold_stuck(state, id, &session, &clock, idle_free.is_some())?;
                    continue;
                };
                let surface = SurfaceId(surface.to_owned());
                let screen = match self.env().host.read_screen(&surface, 60) {
                    Ok(screen) => screen,
                    Err(error) => {
                        self.unmark_idle(&session.id)?;
                        self.error(
                            &format!("stuck-screen:{}", session.id),
                            Some(id),
                            &error.to_string(),
                        )?;
                        continue;
                    }
                };
                let hash = format!("{:016x}", fnv1a(screen.as_bytes()));
                let unchanged = self
                    .store
                    .screen_sample(&session.id)?
                    .map(|before| before == hash);
                self.store.set_screen_sample(&session.id, &hash)?;
                let verdict =
                    watch::stuck_after(clock.idle_age_s, clock.tool_in_flight, unchanged, after);
                if verdict != Stuck::Yes {
                    if unchanged == Some(false) && frees_slot {
                        self.unmark_idle(&session.id)?;
                    }
                    self.hold_stuck(state, id, &session, &clock, idle_free.is_some())?;
                    continue;
                }
                let busy = super::waiting::busy_facts(
                    self.store,
                    id,
                    &session.id,
                    session.claude_pid,
                    &procs,
                )?;
                if idle_free.is_none() {
                    self.report_or_park(
                        state,
                        id,
                        &session,
                        busy,
                        (&surface, &screen),
                        clock.idle_age_s,
                    )?;
                    continue;
                }
                if busy.runs_nothing() && !self.nudge_pending(state, id, &session, busy, &screen)? {
                    self.keep_nudge_memory(&session.id)?;
                    self.free_idle_slot(state, id, &session.id, clock.idle_age_s.unwrap_or(after))?;
                } else {
                    self.unmark_idle(&session.id)?;
                    self.report_stuck(state, id, &session, busy, Some((&surface, &screen)))?;
                }
            }
        }
        self.sweep(FindingId::IdleSlot)?;
        self.sweep(FindingId::Stuck)
    }

    /// The failure ladder (`headwork_core::ladder`): a restarted session that came back is resumed, then each stalled
    /// session that climbs takes the rung due. Shadow mode logs `would-ladder` once an hour and acts on nothing.
    fn ladder(&mut self) -> Result<()> {
        if !self.report.host_up {
            return Ok(());
        }
        self.ladder_resume()?;
        for state in [TaskState::Working, TaskState::InReview] {
            for id in self.store.tasks_in(state)? {
                let Some(session) = self.store.session_of(id)? else {
                    continue;
                };
                if session.state != SessionState::Live {
                    continue;
                }
                let key = stuck_key(&session.id);
                let Some(verdict) = self
                    .store
                    .finding_detail(&key)?
                    .and_then(|detail| serde_json::from_str::<StuckVerdict>(&detail).ok())
                    .filter(|verdict| ladder::climbs(&verdict.word))
                else {
                    continue;
                };
                let Some(stalled_s) = self.store.finding_age_s(&key)? else {
                    continue;
                };
                let task = self.store.task(id)?;
                let taken: Vec<Rung> = self
                    .store
                    .ladder_words(id)?
                    .iter()
                    .filter_map(|word| Rung::of_word(word))
                    .collect();
                let facts = LadderFacts {
                    stalled_s,
                    taken: &taken,
                    model: task.model,
                };
                if let Some(rung) = ladder::next_rung(&facts) {
                    self.take_rung(&task, &session, rung, &verdict)?;
                }
            }
        }
        Ok(())
    }

    fn take_rung(
        &mut self,
        task: &Task,
        session: &SessionRow,
        rung: Rung,
        verdict: &StuckVerdict,
    ) -> Result<()> {
        let id = task.id;
        let actor = self.actor();
        let detail = serde_json::json!({
            "rung": rung.word(), "cause": verdict.word, "task": task.name.to_string(), "model": task.model,
        });
        if !self.enforce {
            let logged = self
                .store
                .seconds_since_event(id, "would-ladder")?
                .is_some_and(|age| age < 3600);
            if !logged {
                self.store.append_event(
                    actor,
                    Some(id),
                    Some(&session.id),
                    "would-ladder",
                    &detail,
                )?;
            }
            return Ok(());
        }
        let surface = session
            .host_surface
            .as_deref()
            .map(|surface| SurfaceId(surface.to_owned()));
        match rung {
            Rung::Nudge => {
                let Some(surface) = surface else {
                    return Ok(());
                };
                let idle = self
                    .env()
                    .host
                    .read_screen(&surface, 60)
                    .is_ok_and(|screen| watch::idle_prompt(&screen));
                if !idle {
                    return Ok(());
                }
                let host = self.env().host;
                if host
                    .send_text(&surface, &ladder::nudge_line(&task.name.to_string()))
                    .is_err()
                {
                    return Ok(());
                }
                drop(host.send_key(&surface, Key::Enter));
            }
            Rung::Restart | Rung::OpusRetry => {
                if rung == Rung::OpusRetry {
                    self.store
                        .set_task_model(id, headwork_core::Model::Opus, actor)?;
                }
                self.store
                    .append_event(actor, Some(id), Some(&session.id), "ladder", &detail)?;
                self.exit_claude(id, session)?;
                return self.applied(FindingId::LadderStep, Some(id), detail);
            }
            Rung::Failed => {
                self.fail_task(task, verdict)?;
            }
        }
        self.store
            .append_event(actor, Some(id), Some(&session.id), "ladder", &detail)?;
        let finding = if rung == Rung::Failed {
            FindingId::TaskFailed
        } else {
            FindingId::LadderStep
        };
        self.applied(finding, Some(id), detail)
    }

    /// Blocks the items of a task that used up the ladder `task_lost` with the word `failed`, and pushes once. Nothing is
    /// dropped or closed: the session stays for the user to look at.
    fn fail_task(&mut self, task: &Task, verdict: &StuckVerdict) -> Result<()> {
        let note = block_note_from_error(&format!("failed: {}", verdict.cause));
        let items = self.store.task_items(task.id.0)?;
        for item in items.live {
            let block = BacklogMove::new(
                Target::Blocked {
                    reason: BlockReason::TaskLost,
                    note: Some(note.clone()),
                },
                BacklogActor::Headwork,
                self.actor(),
                true,
            );
            if let Err(error) = self.store.move_backlog_item(item, &block) {
                self.error(
                    &format!("ladder-block:{item}"),
                    Some(task.id),
                    &error.to_string(),
                )?;
            }
        }
        self.notify(&format!(
            "{} failed after a nudge, a restart and a retry: {}",
            task.name, verdict.cause
        ));
        Ok(())
    }

    /// Resumes each interrupted task whose newest ladder rung was a restart that no resume followed.
    fn ladder_resume(&mut self) -> Result<()> {
        let machine = self.store.machine_mode()?;
        if !super::dispatch::may_dispatch(self.store)? {
            return Ok(());
        }
        for id in self.store.tasks_by_age(TaskState::Interrupted)? {
            let words = self.store.ladder_words(id)?;
            if !words
                .last()
                .and_then(|word| Rung::of_word(word))
                .is_some_and(Rung::restarts)
            {
                continue;
            }
            let task = self.store.task(id)?;
            if self.store.slot_refusal(id)?.is_some() {
                continue;
            }
            let resumed =
                super::resume::resume_interrupted(self.store, self.env(), &task, machine)?;
            let detail = serde_json::to_value(&resumed.outcome)?;
            if matches!(resumed.outcome, TaskOutcome::Skipped { .. }) {
                continue;
            }
            self.store.append_event(
                self.actor(),
                Some(id),
                None,
                "ladder",
                &serde_json::json!({ "rung": "resumed", "outcome": detail }),
            )?;
            self.applied(FindingId::LadderStep, Some(id), detail)?;
        }
        Ok(())
    }

    fn unmark_idle(&mut self, session: &str) -> Result<()> {
        let actor = self.actor();
        self.store.set_session_idle(session, false, actor)?;
        Ok(())
    }

    /// Keeps an open `stuck` finding of this session standing on a look that does not show it stuck (the idle clock
    /// was reset by `rules-injected`, or the screen changed once): while the session has run no `prompt` and no
    /// `tool-used` event since the finding was raised and runs no tool now, the finding is raised again through
    /// `report_stuck`, so it is not cleared, re-told on schedule, and replaced when its cause changes. A session that
    /// would free its idle slot is not held.
    fn hold_stuck(
        &mut self,
        state: TaskState,
        id: TaskId,
        session: &SessionRow,
        clock: &SessionClock,
        frees_slot: bool,
    ) -> Result<()> {
        if clock.tool_in_flight {
            return Ok(());
        }
        let key = stuck_key(&session.id);
        if !self
            .store
            .open_finding_keys(FindingId::Stuck)?
            .contains(&key)
            || self.store.session_moved_since_finding(&key, &session.id)?
        {
            return Ok(());
        }
        let slots = self.t.slots;
        let busy =
            super::waiting::busy_facts(self.store, id, &session.id, session.claude_pid, &|| {
                slots.processes()
            })?;
        if frees_slot && busy.runs_nothing() {
            return Ok(());
        }
        self.report_stuck(state, id, session, busy, None)
    }

    fn many_sessions(&mut self) -> Result<()> {
        let limit = self.env().config.watch.many_sessions;
        let live = self.store.live_session_pids()?.len();
        if watch::many_sessions(live, limit) {
            self.standing(
                "many-sessions",
                FindingId::ManySessions,
                None,
                Status::Standing,
                &serde_json::json!({ "live": live, "limit": limit }),
                Some(&format!(
                    "{live} sessions are live, more than the {limit} that [watch] many_sessions tells about; nothing is capped"
                )),
            )?;
        }
        self.sweep(FindingId::ManySessions)
    }

    /// A session in a state that never frees its slot by idling: reported `stuck`, except a `working` one quiet for the
    /// park limit whose cause is nothing pending, which frees its slot and is told to be parked as a backlog item.
    fn report_or_park(
        &mut self,
        state: TaskState,
        id: TaskId,
        session: &SessionRow,
        busy: WaitFacts,
        (surface, screen): (&SurfaceId, &str),
        idle_age_s: Option<u64>,
    ) -> Result<()> {
        let park_after = watch::idle_park_after(state, &self.limits);
        let parks = park_after
            .zip(idle_age_s)
            .is_some_and(|(limit, age)| age >= limit)
            && busy.runs_nothing()
            && self.stuck_verdict(id, session, busy)?.0 == StuckCause::NothingPending;
        if parks {
            self.keep_nudge_memory(&session.id)?;
            return self.free_idle_slot(state, id, &session.id, idle_age_s.unwrap_or_default());
        }
        if park_after.is_some() {
            self.unmark_idle(&session.id)?;
        }
        self.report_stuck(state, id, session, busy, Some((surface, screen)))
    }

    fn stuck_facts(&self, id: TaskId, session: &SessionRow, busy: WaitFacts) -> Result<StuckFacts> {
        let task = self.store.task(id)?;
        let prs = self.store.recorded_prs(id)?;
        let numbered = |state: PullState| {
            prs.iter()
                .rev()
                .find(|pr| pr.state == state.as_str())
                .map(|pr| pr.number)
        };
        let merged_pr = numbered(PullState::Merged);
        let open_pr = numbered(PullState::Open);
        let open_row = prs
            .iter()
            .rev()
            .find(|pr| pr.state == PullState::Open.as_str());
        let review = match self.store.open_review_of_part(id)? {
            Some(review) => Some((review, true)),
            None => self
                .store
                .reviews_of(id)?
                .pop()
                .map(|review| (review, false)),
        }
        .map(|(review, as_reviewer)| ReviewView {
            id: review.id,
            state: review.state,
            has_part: review.part_id.is_some(),
            as_reviewer,
        });
        Ok(StuckFacts {
            open_ask: self.store.open_ask_for_task(id)?,
            own_job: busy.running_job,
            background_wait: busy.background_work
                || (busy.shell_running && session.claude_pid.is_some()),
            live_part: busy.live_part,
            review,
            merged_pr,
            open_pr,
            open_pr_checks: open_row.and_then(|pr| pr.checks_state),
            open_pr_mergeable: open_row.and_then(|pr| pr.mergeable),
            waits_on: self
                .store
                .waiting_dependency(&task)?
                .map(|dependency| dependency.name.to_string()),
            ended_job: self.store.job_ended_while_quiet(id, &session.id)?,
            merged_dependency: self
                .store
                .dependency_merged_while_quiet(id, &session.id)?
                .map(|dependency| self.name(dependency))
                .transpose()?,
        })
    }

    /// Types the cause's nudge line into a quiet session's pane, once per cause per episode (the words already nudged
    /// ride in the finding's detail), only while the screen shows the idle prompt, and never into a session that is not a task's. In
    /// shadow mode it logs a `would-nudge` event instead; under `hooks.enforce` it sends the line and logs `nudge`.
    /// The verdict a `stuck` finding of this session would carry on this look, with the words already nudged in the
    /// episode carried over from the open finding's detail. A detail that does not parse starts the memory afresh.
    fn stuck_verdict(
        &self,
        id: TaskId,
        session: &SessionRow,
        busy: WaitFacts,
    ) -> Result<(StuckCause, StuckVerdict)> {
        let cause = StuckCause::of(&self.stuck_facts(id, session, busy)?);
        let previous = self
            .store
            .finding_detail(&stuck_key(&session.id))?
            .and_then(|detail| serde_json::from_str::<StuckVerdict>(&detail).ok());
        let mut verdict = cause.verdict();
        if let Some(before) = previous {
            verdict.told = before.told;
            verdict.nudged = before.nudged;
        }
        Ok((cause, verdict))
    }

    /// Whether a session that would free its idle slot has a nudge due instead: a lead in `in_review` whose review
    /// finished, failed or waits on its answers is nudged, not parked.
    fn nudge_pending(
        &self,
        state: TaskState,
        id: TaskId,
        session: &SessionRow,
        busy: WaitFacts,
        screen: &str,
    ) -> Result<bool> {
        let (cause, verdict) = self.stuck_verdict(id, session, busy)?;
        Ok(verdict.nudge_due(&cause, state, screen).is_some())
    }

    /// Types the nudge due for the cause into the session's pane (see `StuckVerdict::nudge_due`) and returns whether it
    /// did. In shadow mode it logs a `would-nudge` event instead; under `hooks.enforce` it sends the line and Enter and
    /// logs `nudge`. The word counts as nudged once the line is in the pane, even when Enter then fails, so a stranded
    /// line is reported as a tick error and never typed twice; a line that could not be typed is tried again later.
    fn nudge(
        &mut self,
        state: TaskState,
        id: TaskId,
        session: &SessionRow,
        cause: &StuckCause,
        verdict: &mut StuckVerdict,
        (surface, screen): (&SurfaceId, &str),
    ) -> Result<bool> {
        let Some(line) = verdict.nudge_due(cause, state, screen) else {
            return Ok(false);
        };
        let word = cause.word();
        let actor = self.actor();
        if !self.enforce {
            verdict.nudged.push(word.to_owned());
            let data = serde_json::json!({ "cause": word, "text": line });
            self.store.append_event(
                actor,
                Some(id),
                Some(&session.id),
                EVENT_WOULD_NUDGE,
                &data,
            )?;
            return Ok(true);
        }
        let host = self.env().host;
        let key = format!("nudge:{}", session.id);
        if let Err(error) = host.send_text(surface, &line) {
            self.error(&key, Some(id), &error.to_string())?;
            return Ok(false);
        }
        verdict.nudged.push(word.to_owned());
        let entered = host.send_key(surface, Key::Enter);
        let data = serde_json::json!({ "cause": word, "text": line, "entered": entered.is_ok() });
        self.store
            .append_event(actor, Some(id), Some(&session.id), EVENT_NUDGE, &data)?;
        if let Err(error) = entered {
            self.error(
                &key,
                Some(id),
                &format!("the nudge line was typed but Enter failed: {error}"),
            )?;
        }
        Ok(true)
    }

    fn report_stuck(
        &mut self,
        state: TaskState,
        id: TaskId,
        session: &SessionRow,
        busy: WaitFacts,
        look: Option<(&SurfaceId, &str)>,
    ) -> Result<()> {
        let name = self.name(id)?;
        let key = stuck_key(&session.id);
        let (cause, mut verdict) = self.stuck_verdict(id, session, busy)?;
        let quiet = self.store.finding_quiet_s(&key)?;
        let nudged = match look {
            Some(look) => self.nudge(state, id, session, &cause, &mut verdict, look)?,
            None => false,
        };
        let place = if state == TaskState::Working {
            String::new()
        } else {
            format!(" in {state}")
        };
        let mut notice = format!("{name} looks stuck{place}: {}", verdict.line());
        if nudged {
            notice.push_str(if self.enforce {
                " (nudged)"
            } else {
                " (would nudge)"
            });
        }
        let actor = self.actor();
        if !verdict.informational {
            if quiet.is_none() {
                verdict.told = Some(verdict.word.clone());
            } else if verdict.told.as_deref() != Some(verdict.word.as_str())
                && quiet.is_some_and(|quiet| quiet >= CAUSE_CHANGE_QUIET_S)
            {
                verdict.told = Some(verdict.word.clone());
                self.notify_finding(FindingId::Stuck, &notice);
                self.store
                    .note_finding_told(&key, FindingId::Stuck, Some(id), actor)?;
            }
        }
        let mut detail = serde_json::to_value(&verdict)?;
        detail["state"] = serde_json::json!(state.as_str());
        let is_new = self.standing(
            &key,
            FindingId::Stuck,
            Some(id),
            Status::Standing,
            &detail,
            (!verdict.informational && !verdict.needs_action).then_some(notice.as_str()),
        )?;
        if is_new {
            if verdict.needs_action {
                self.notify_finding(FindingId::Stuck, &notice);
            }
            return Ok(());
        }
        self.store.refresh_finding_detail(&key, &detail)?;
        if verdict.needs_action
            && self.report.host_up
            && self
                .store
                .finding_quiet_s(&key)?
                .is_some_and(|quiet| quiet >= ESCALATED_RETELL_S)
        {
            self.notify_finding(FindingId::Stuck, &format!("Still open: {notice}"));
            self.store
                .note_finding_told(&key, FindingId::Stuck, Some(id), actor)?;
        }
        if verdict.informational
            && self.report.host_up
            && self.retell_due(&key, FindingId::Stuck)?
        {
            self.notify_finding(FindingId::Stuck, &format!("Still open: {notice}"));
            self.store
                .note_finding_told(&key, FindingId::Stuck, Some(id), actor)?;
        }
        Ok(())
    }

    /// Keeps the open `stuck` finding of a session that frees its idle slot standing when it remembers a nudge, so the
    /// episode's memory of what was nudged survives and the same line is not typed again on the next look.
    fn keep_nudge_memory(&mut self, session: &str) -> Result<()> {
        let key = stuck_key(session);
        let nudged = self
            .store
            .finding_detail(&key)?
            .and_then(|detail| serde_json::from_str::<StuckVerdict>(&detail).ok())
            .is_some_and(|verdict| !verdict.nudged.is_empty());
        if nudged {
            self.seen.entry(FindingId::Stuck).or_default().push(key);
        }
        Ok(())
    }

    fn free_idle_slot(
        &mut self,
        state: TaskState,
        id: TaskId,
        session: &str,
        idle_s: u64,
    ) -> Result<()> {
        let name = self.name(id)?;
        let actor = self.actor();
        self.store.set_session_idle(session, true, actor)?;
        let key = format!("idle-slot:{session}");
        let detail = serde_json::json!({ "idle_s": idle_s, "state": state.as_str() });
        if state != TaskState::Working {
            let notice = format!(
                "{name} has sat idle at its prompt for {} min in {state}: its worker slot is freed; it stays open until it is closed",
                idle_s / 60
            );
            return self
                .standing(
                    &key,
                    FindingId::IdleSlot,
                    Some(id),
                    Status::Standing,
                    &detail,
                    Some(&notice),
                )
                .map(drop);
        }
        let notice = format!(
            "{name} has sat idle at its prompt for {} min with nothing pending: park it as backlog: \
             file or update an item `blocked --reason event`, then close it; its slot is freed",
            idle_s / 60
        );
        let first = self.standing(
            &key,
            FindingId::IdleSlot,
            Some(id),
            Status::Standing,
            &detail,
            None,
        )?;
        if first {
            self.notify_finding(FindingId::Stuck, &notice);
        } else if self.report.host_up && self.retell_due(&key, FindingId::IdleSlot)? {
            self.notify_finding(FindingId::Stuck, &format!("Still open: {notice}"));
            let actor = self.actor();
            self.store
                .note_finding_told(&key, FindingId::IdleSlot, Some(id), actor)?;
        }
        Ok(())
    }

    fn asks(&mut self) -> Result<()> {
        let actor = self.actor();
        self.store.supersede_asks_of_closed(actor)?;
        self.store.supersede_dead_session_asks(actor)?;
        for ask in self.store.overdue_asks(self.limits.ask_remind)? {
            if !watch::ask_due(ask.age_s, ask.since_notified_s, &self.limits) {
                continue;
            }
            let who = match ask.task_id {
                Some(id) => self.name(id)?,
                None => "headwork".to_owned(),
            };
            self.notify(&format!(
                "{who} has waited {} min for your answer: {}",
                ask.age_s / 60,
                ask.question
            ));
            self.store.mark_ask_notified(ask.id)?;
            self.applied(
                FindingId::AskStale,
                ask.task_id,
                serde_json::json!({ "ask": ask.id.0, "age_s": ask.age_s }),
            )?;
        }
        Ok(())
    }

    /// Starts a detached `headwork update` when a poll is due ([`headwork_core::update::poll_due`]); the tick never asks
    /// GitHub itself. Autoupdate is not enforcement: it runs whatever `[hooks] enforce` says.
    fn update(&mut self) -> Result<()> {
        let env = self.env();
        if !env.config.update.enabled {
            return Ok(());
        }
        let disk = self
            .t
            .disks
            .free_bytes(env.home.root())
            .map_or(DiskLevel::Ok, |free| watch::disk_level(free, &self.limits));
        let facts = updates::poll_facts(env.home, env.config, self.store, disk, updates::now_ms())?;
        if !headwork_core::update::poll_due(&facts) {
            return Ok(());
        }
        self.report.update = Some(updates::trigger(
            self.store,
            self.t.updates,
            self.actor(),
            None,
            TriggeredBy::Tick,
            vec!["update".to_owned()],
        )?);
        Ok(())
    }

    fn waiting(&mut self) -> Result<()> {
        let actor = self.actor();
        super::waiting::recheck_all(self.store, self.t.slots, actor)?;
        Ok(())
    }

    /// Tells the user, once a day at most, of each queued task whose dependency is gone and never merges.
    fn dead_dependencies(&mut self) -> Result<()> {
        for id in self.store.tasks_in(TaskState::Queued)? {
            let task = self.store.task(id)?;
            let Some(gone) = self.store.gone_dependency(&task)? else {
                continue;
            };
            let detail =
                serde_json::json!({ "depends_on": gone.name.to_string(), "state": gone.state });
            let is_new = self.standing(
                &format!("dead-dependency:{}:{}", id.0, gone.id.0),
                FindingId::DeadDependency,
                Some(id),
                Status::Standing,
                &detail,
                None,
            )?;
            let since = self.store.seconds_since_event(id, DEAD_DEPENDENCY_TOLD)?;
            if is_new || since.is_none_or(|age| age >= DEAD_DEPENDENCY_RENOTIFY_S) {
                self.notify_finding(
                    FindingId::DeadDependency,
                    &format!(
                        "{} waits on {} ({}), which will never merge: drop it or re-point it",
                        task.name,
                        gone.name,
                        gone.state.as_str()
                    ),
                );
                let actor = self.actor();
                self.store
                    .append_event(actor, Some(id), None, DEAD_DEPENDENCY_TOLD, &detail)?;
            }
        }
        self.sweep(FindingId::DeadDependency)
    }

    fn queue(&mut self) -> Result<()> {
        if self.over_sandbox() || self.report.queue_paused {
            return Ok(());
        }
        let machine = self.store.machine_mode()?;
        if machine == MachineMode::Normal || machine == MachineMode::Resuming {
            if self.pass == Pass::Full {
                super::prs::refresh_dependencies(self.store, self.env(), self.t.git)?;
            }
            self.report.started = pump(self.store, self.env(), self.t.git)?;
        }
        Ok(())
    }
}
