//! `tick`: the watchdog and reconciler of design section 3.4. One run compares the store with reality and records
//! what it finds.
//!
//! Recording what happened is bookkeeping and always runs: a spawn that timed out, a pane that vanished, a pull
//! request that merged, the queue, answers to the tick's own asks. Ending things (processes, merged tasks past their
//! grace) is enforcement and runs only for a [`TickStage`] that acts; in shadow mode the tick reports each as
//! a `shadow` finding and acts on none. The exceptions are the stages of [`TickStage`], fixed in code: the checked
//! close of a merged task past its grace and the ending of a closing task's own session act; the others stay in shadow
//! mode. A finding that stands is logged once and cleared when it ends.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use headwork_adapters::disk::{Disks, volume_of};
use headwork_adapters::git::GitHost;
use headwork_adapters::host::{Choice, Key, SurfaceId, TerminalHost, WorkspaceId};
use headwork_core::backlog::{BlockReason, ItemStatus, block_note_from_error};
use headwork_core::config::ResumeOccasion;
use headwork_core::exit::ExitMode;
use headwork_core::gate::{GateClass, Owner, lasted_minutes};
use headwork_core::lifecycle::{CloseCause, CloseFacts, MergeSource, PrEnd, WorktreeEnd};
use headwork_core::needs_you::{LOST_AGAIN_S, SETTLE_S, SettledBy, settled_by};
use headwork_core::tick_cadence::Pass;
use headwork_core::watch::{self, DiskLevel, Limits, MergedSession, TickStage};
use headwork_core::{
    Actor, AskState, FindingId, MachineMode, PullState, SessionState, TaskShape, TaskState,
    Trigger, UnsettledFallback,
};
use headwork_store::{
    EVENT_LAUNCH_RETRY, ReviewRow, SessionRow, Store, StoreError, Task, TaskId, WaitingAsk,
};
use serde::Serialize;

use super::close::{
    RemovalMode, finish, removal_status, remove_worktree, surface_not_lost, surface_present,
};
use super::exit::ExitTarget;
use super::hidden::HiddenSession;
use super::installs::InstallError;
use super::lost::{self, LostCause, RUNNING};
use super::open::Opened;
use super::resume::TaskOutcome;
use super::rules;
use super::session_procs;
use super::spawn::{Pumped, pump};
use super::update::{self as updates, ReleaseWatch, Reminded, UpdateStarter};
use super::{Env, slashed};
use headwork_core::removal::RemovalDecision;

mod kept;
mod needs_you;
mod quiet;

/// How long a held item waits before `item-held-long` stands.
const HELD_LONG_HOURS: u32 = 24;

/// How long an item may be in progress with no task before `item-stranded` names it.
const STRANDED_IDLE_S: u32 = 3600;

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

/// Seconds a start may take before it records its session, which it does once its worktree stands: two worktree commands at
/// their own limit.
const PREPARE_LIMIT_S: u64 = 2 * headwork_adapters::worktree::COMMAND_TIMEOUT.as_secs();

/// The event of a machine-wide loss: two or more running tasks were lost in one pass.
///
/// Its `since_event` is the id of the newest event before the loss; a task interrupted after it was lost with the machine.
pub const EVENT_MACHINE_LOSS: &str = "machine-loss";

/// One pass of the tick over the host: its read-only listings are read once until a call changes panes or sessions
/// ([`TerminalHost::begin_pass`]), and forgotten when the pass ends, however it ends.
struct HostPass<'a>(&'a dyn TerminalHost);

impl<'a> HostPass<'a> {
    fn begin(host: &'a dyn TerminalHost) -> Self {
        host.begin_pass();
        Self(host)
    }
}

impl Drop for HostPass<'_> {
    fn drop(&mut self) {
        self.0.end_pass();
    }
}

/// Whether the task became interrupted because its session was lost (`process-lost`) and that session was not ended by
/// the user: a `SessionEnd` leaves the session `ended`, a lost one `gone`.
pub(super) fn lost_not_ended(store: &Store, id: TaskId) -> Result<bool> {
    Ok(store
        .trigger_of_transition_to(id, TaskState::Interrupted)?
        .as_deref()
        == Some(
            Trigger::ProcessLost {
                machine: MachineMode::Normal,
            }
            .name(),
        )
        && store
            .session_of(id)?
            .is_some_and(|session| session.state == SessionState::Gone))
}

/// Whether the tick reopens an interrupted task by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reopening {
    /// No: its session was ended, or it was lost again within [`LOST_AGAIN_S`] of its last reopening. The user is asked.
    Never,
    /// Once it has been down for [`SETTLE_S`].
    Settling,
    /// Now, when dispatch runs and its project has room.
    Due,
}

/// How the tick treats the interrupted `task`: a lost session is reopened after [`SETTLE_S`], unless it was lost within
/// [`LOST_AGAIN_S`] of the task's last reopening, whoever reopened it. A session that ended stays ended, except a reviewer's
/// while its review is open, since its lead waits on it.
pub(super) fn reopening(store: &Store, task: &Task) -> Result<Reopening> {
    let id = task.id;
    if !lost_not_ended(store, id)? && store.open_review_of_part(id)?.is_none() {
        return Ok(Reopening::Never);
    }
    if store
        .reopened_before_loss_s(id)?
        .is_some_and(|gap| gap < LOST_AGAIN_S)
    {
        return Ok(Reopening::Never);
    }
    let settled = store
        .seconds_since_transition_to(id, TaskState::Interrupted)?
        .is_none_or(|age| age >= SETTLE_S);
    Ok(if settled {
        Reopening::Due
    } else {
        Reopening::Settling
    })
}

/// The event of a job a machine loss killed that the tick started again, with the `job`, its `label` and the `outcome`.
const EVENT_JOB_LOST_RESTART: &str = "job-lost-restart";

/// The event of an automatic resume of an interrupted task, with its `outcome`.
pub(super) const EVENT_AUTO_RESUME: &str = "auto-resume";

/// The topic of the ask about a worktree that cannot be removed.
pub(super) const WORKTREE_TOPIC: &str = "worktree";

/// The seconds a `hook-failed` event keeps the `hook-failing` finding standing.
const HOOK_FAILING_WINDOW_S: u64 = 30 * 60;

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

/// Whether the newest `worktree` ask of the task, which only older builds opened, was answered `Keep`.
pub(super) fn was_told_to_keep(store: &Store, id: TaskId) -> Result<bool> {
    for topic in [WORKTREE_TOPIC, WORKTREE_DONE] {
        if let Some(ask) = store.topic_ask(id, topic)? {
            return Ok(ask.answer.is_some_and(|answer| answer.starts_with("Keep")));
        }
    }
    Ok(false)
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
    /// Restarts a desk or console on an older build, detached; [`super::update::Detached`] in production.
    pub updates: &'a dyn UpdateStarter,
    /// What the update reminder reads: the installed build and the newest release; [`super::update::Watching`] in production.
    pub watch: &'a dyn ReleaseWatch,
    /// The processes, to tell whether a session that waits on the user runs anything; [`super::waiting::LiveSlots`]
    /// in production.
    pub slots: &'a dyn super::waiting::SlotProbe,
    /// Stages that act besides those [`TickStage::acts`] fixes in code; empty in production, set by tests that exercise an acting stage.
    pub also_acting: &'a [TickStage],
}

/// Why a pass could not close a task that is finished or closing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NotClosed {
    /// Something of the task's own still runs and its end lets the close go on.
    Waits,
    /// The look at it failed, so nothing is known; the failure is a tick error.
    Unknown,
    /// It goes no further by itself, for this reason.
    Stands(String),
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
    /// The queue was held back because a disk is nearly full.
    pub queue_paused: bool,
    /// The findings of this run.
    pub lines: Vec<Line>,
    /// What the queue started.
    pub started: Vec<Pumped>,
    /// What the update reminder's poll found (`[update] poll_min`), when one was due.
    pub update: Option<Reminded>,
    /// What the read of the transcripts changed since the last read did (`docs/usage.md`).
    pub usage: Option<super::usage::IngestReport>,
    /// The per-response rows older than `[usage] keep_days` this run summed per day, when there were any.
    pub usage_rolled_up: Option<headwork_store::RolledUp>,
    /// The stages this pass ran, in run order, with their time and spawns.
    pub stages: Vec<StageTime>,
}

/// The stages about this machine's own headwork: the gate slots, a newer release, desks on an old build, migration notes and
/// installed builds. A sandbox or an eval home runs none of them.
pub const MACHINE_STAGES: &[&str] = &[
    "gates",
    "update",
    "desk_reload",
    "migration_check",
    "installs",
];

/// How long one stage of a pass took and how many child processes it started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StageTime {
    /// The stage's name.
    pub stage: String,
    /// Milliseconds the stage ran.
    pub ms: u64,
    /// Child processes it started.
    pub spawns: u64,
}

/// The `n` slowest of `stages`, slowest first, as `name spawns/ms ms` joined by commas; empty when no stage ran.
#[must_use]
pub fn slowest(stages: &[StageTime], n: usize) -> String {
    let mut sorted: Vec<&StageTime> = stages.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.ms));
    sorted
        .iter()
        .take(n)
        .map(|s| format!("{} {}/{} ms", s.stage, s.spawns, s.ms))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Milliseconds from which a stage is listed by [`costly`] though it started no child process.
pub const COSTLY_MS: u64 = 100;

/// Every stage of `stages` that started a child process or ran [`COSTLY_MS`] or longer, in run order, as `name spawns/ms`
/// joined by commas; empty when none did.
#[must_use]
pub fn costly(stages: &[StageTime]) -> String {
    stages
        .iter()
        .filter(|s| s.spawns > 0 || s.ms >= COSTLY_MS)
        .map(|s| format!("{} {}/{}", s.stage, s.spawns, s.ms))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The two stages that talk to GitHub, as `github pull_requests <spawns>/<ms> ms, pr_comments <spawns>/<ms> ms`; a stage
/// the pass did not run shows `-`.
#[must_use]
pub fn github_stages(stages: &[StageTime]) -> String {
    let one = |name: &str| {
        stages.iter().find(|s| s.stage == name).map_or_else(
            || format!("{name} -"),
            |s| format!("{name} {}/{} ms", s.spawns, s.ms),
        )
    };
    format!("github {}, {}", one("pull_requests"), one("pr_comments"))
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
/// A fast pass then asks nothing it already knows: whether the queue was held back, as the last full pass found it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickCache {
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
    let _snapshot = HostPass::begin(env.host);
    let mut run = Run {
        store,
        t: tick_env,
        limits: tick_env.limits,
        pass,
        seen: BTreeMap::new(),
        stopped: Vec::new(),
        unsure: Vec::new(),
        told_errors: Vec::new(),
        refused: BTreeMap::new(),
        report: TickReport {
            queue_paused: pass == Pass::Fast && cache.queue_paused,
            lines: Vec::new(),
            started: Vec::new(),
            update: None,
            usage: None,
            usage_rolled_up: None,
            stages: Vec::new(),
        },
    };
    run.stage("rules", Run::rules)?;
    run.stage("hidden_sessions", Run::hidden_sessions)?;
    run.stage("trust_prompts", Run::trust_prompts)?;
    run.stage("starts", Run::starts)?;
    run.stage("lost_sessions", Run::lost_sessions)?;
    run.stage("auto_resumes", Run::auto_resumes)?;
    run.stage("lost_jobs", Run::lost_jobs)?;
    run.stage("orphan_panes", Run::orphan_panes)?;
    run.stage("session_touches", Run::session_touches)?;
    run.stage("titles", Run::titles)?;
    run.stage("pull_requests", Run::pull_requests)?;
    run.stage("pr_comments", Run::pr_comments)?;
    run.stage("merged_grace", Run::merged_grace)?;
    run.stage("merged_idle", Run::merged_idle)?;
    run.stage("reported_done", Run::reported_done)?;
    run.stage("kept_worktrees", Run::kept_worktrees)?;
    run.stage("closing", Run::closing)?;
    run.stage("parts", Run::parts)?;
    run.stage("reviews", Run::reviews)?;
    run.stage("gates", Run::gates)?;
    run.stage("disks", Run::disks)?;
    run.stage("quiet", Run::quiet)?;
    run.stage("many_sessions", Run::many_sessions)?;
    run.stage("asks", Run::asks)?;
    run.stage("waiting", Run::waiting)?;
    run.stage("queue", Run::queue)?;
    run.stage("sidebar", Run::sidebar)?;
    run.stage("dead_dependencies", Run::dead_dependencies)?;
    run.stage("update", Run::update)?;
    run.stage("desk_reload", Run::desk_reload)?;
    run.stage("migration_check", Run::migration_check)?;
    run.stage("installs", Run::installs)?;
    run.stage("epics", Run::epics)?;
    run.stage("dispatch", Run::dispatch_pause)?;
    run.stage("items", Run::items)?;
    run.stage("store_backup", Run::store_backup)?;
    run.stage("feature_checks", Run::feature_checks)?;
    run.stage("digest", Run::digest)?;
    run.stage("push_outbox", Run::push_outbox)?;
    run.stage("usage", Run::usage)?;
    run.stage("hooks", Run::hooks)?;
    run.stage("needs_you", Run::needs_you)?;
    cache.queue_paused = run.report.queue_paused;
    if pass == Pass::Full {
        run.sweep(FindingId::TickError)?;
        run.sweep(FindingId::TickHung)?;
        run.store.record_tick()?;
    }
    Ok(run.report)
}

impl Run<'_, '_> {
    fn acts(&self, stage: TickStage) -> bool {
        stage.acts() || self.t.also_acting.contains(&stage)
    }
}

struct Run<'a, 'b> {
    store: &'a mut Store,
    t: &'a TickEnv<'b>,
    limits: Limits,
    pass: Pass,
    seen: BTreeMap<FindingId, Vec<String>>,
    stopped: Vec<String>,
    /// The keys of the tick errors that have a notice of their own, with the way out.
    told_errors: Vec<String>,
    /// The tasks a step of this pass failed for: what is known of them may be out of date.
    unsure: Vec<TaskId>,
    /// Why this pass could not close a finished or closing task.
    refused: BTreeMap<TaskId, NotClosed>,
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
        let name = task.and_then(|id| self.name(id).ok());
        let session = task
            .and_then(|id| self.store.session_of(id).ok().flatten())
            .map(|session| session.id);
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
        let name = task.and_then(|id| self.name(id).ok());
        self.seen.entry(rule).or_default().push(key.to_owned());
        let actor = self.actor();
        let is_new = self.store.raise_finding(key, rule, task, detail, actor)?;
        if let Some(text) = notice {
            if is_new {
                self.notify_finding(rule, text);
            } else if self.retell_due(key, rule)?
                && self.notify_finding(rule, &format!("Still open: {text}"))
            {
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

    /// Pushes a finding's notice unless `[notify] push` keeps that kind digest-only. `false` when the host cannot be run, so
    /// the notice reached nobody.
    fn notify_finding(&self, rule: FindingId, text: &str) -> bool {
        !self.env().config.notify.pushes(rule) || self.notify(text)
    }

    /// Whether a notification of `text` reached a terminal somebody has open.
    fn delivered(&self, text: &str) -> bool {
        self.env().host.notify(text).is_ok()
    }

    fn notify(&self, text: &str) -> bool {
        !matches!(self.env().host.notify(text), Err(error) if error.cannot_run())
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

    /// Runs `step` for each task of `stage`, so one task's failure never stops the others
    /// ([`Self::settle_task`]). `rules` are the findings the stage sweeps.
    fn each_task(
        &mut self,
        stage: &str,
        rules: &[FindingId],
        ids: impl IntoIterator<Item = TaskId>,
        mut step: impl FnMut(&mut Self, TaskId) -> Result<()>,
    ) -> Result<()> {
        for id in ids {
            let result = step(self, id);
            self.settle_task(stage, rules, id, result)?;
        }
        Ok(())
    }

    /// Takes the outcome of one task's step: a failure is recorded as that task's `tick-error`, which clears once the step
    /// succeeds, and the task's open findings of `rules` are kept from this pass's sweep. A host session whose state is
    /// unknown is no task's error: [`Self::hidden_sessions`] reports it.
    fn settle_task(
        &mut self,
        stage: &str,
        rules: &[FindingId],
        id: TaskId,
        result: Result<()>,
    ) -> Result<()> {
        let Err(error) = result else {
            return Ok(());
        };
        self.unsure.push(id);
        for (rule, key) in self.store.open_task_findings(id)? {
            if rules.contains(&rule) {
                self.seen.entry(rule).or_default().push(key);
            }
        }
        if !super::is_unknown(&error) {
            let cannot_run = super::host_cannot_run(&error);
            let message = format!("{error:#}");
            self.failed(&format!("{stage}:{id}"), Some(id), cannot_run, &message)?;
        }
        Ok(())
    }

    /// Records a failed look as a tick error under `key`. A host that cannot be run at all goes under the one key
    /// [`super::HOST_ERROR`] instead, whatever stage, task or session met it, and stays one line however many did.
    fn failed(
        &mut self,
        key: &str,
        task: Option<TaskId>,
        host_cannot_run: bool,
        message: &str,
    ) -> Result<()> {
        if !host_cannot_run {
            return self.error(key, task, message);
        }
        let host = format!("tick-error:{}", super::HOST_ERROR);
        let listed = self
            .seen
            .get(&FindingId::TickError)
            .is_some_and(|keys| keys.contains(&host));
        if listed {
            return Ok(());
        }
        self.error(super::HOST_ERROR, None, message)
    }

    /// Turns the hook journal into events, then keeps the standing finding `hook-failing` while a `hook-failed` event falls in
    /// the last [`HOOK_FAILING_WINDOW_S`] seconds (`docs/internals.md`, "Hook failures").
    fn hooks(&mut self) -> Result<()> {
        super::hook_journal::ingest(self.store, self.env().home.root())?;
        let recent = self.store.events_of_kind_within(
            super::hook_journal::EVENT_HOOK_FAILED,
            HOOK_FAILING_WINDOW_S,
        )?;
        if !recent.is_empty() {
            let summary = super::hook_journal::FailureSummary::of(&recent);
            let notice = format!(
                "hook failures: {} in 30 min (newest: {} {} on {}: {})",
                summary.total,
                summary.newest_event,
                summary.newest_kind,
                summary.newest_version,
                summary.newest_error
            );
            self.standing(
                "hook-failing",
                FindingId::HookFailing,
                None,
                Status::Standing,
                &serde_json::json!({
                    "count": summary.total,
                    "by_kind": summary.by_kind,
                    "newest": {
                        "event": summary.newest_event,
                        "kind": summary.newest_kind,
                        "version": summary.newest_version,
                        "error": summary.newest_error,
                    },
                }),
                Some(&notice),
            )?;
        }
        self.sweep(FindingId::HookFailing)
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

    /// Tells the store which done dependencies of an `installed` edge the installed headwork now contains, so the items that
    /// wait for them start. A dependency that cannot be read stays not installed and is named in a `tick-error`.
    fn installs(&mut self) -> Result<()> {
        let settled = super::installs::settle(self.store, self.env(), self.t.git)?;
        for (dep, error) in settled.errors {
            let key = format!("installs:{dep}");
            match error {
                InstallError::Unreadable(message) if dep == 0 => {
                    self.error(&key, None, &message)?;
                }
                InstallError::Unreadable(message) => {
                    let what = format!("#{dep} is merged but not known to be installed: {message}");
                    self.error(&key, None, &what)?;
                }
                InstallError::NoMergedPr { waiting } => {
                    self.never_installable(&key, dep, &waiting)?;
                }
            }
        }
        Ok(())
    }

    /// Keeps the finding for a done dependency `dep` that has nothing to install, and tells the user once, when it first
    /// appears, how to remove each edge of `waiting`.
    fn never_installable(&mut self, key: &str, dep: i64, waiting: &[i64]) -> Result<()> {
        let ways: Vec<String> = waiting
            .iter()
            .map(|id| format!("`headwork backlog undepend {id} --on {dep}`"))
            .collect();
        let items: Vec<String> = waiting.iter().map(|id| format!("#{id}")).collect();
        let text = format!(
            "#{dep} is done with no merged headwork pull request, so {} can never see it installed; remove the edge: {}",
            items.join(", "),
            ways.join(", ")
        );
        let key = format!("tick-error:{key}");
        self.told_errors.push(key.clone());
        let is_new = self.standing(
            &key,
            FindingId::TickError,
            None,
            Status::Standing,
            &serde_json::json!({ "error": text }),
            None,
        )?;
        if is_new {
            self.notify_finding(FindingId::TickError, &text);
        }
        Ok(())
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
        self.stalled_items()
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
        self.sweep(FindingId::ItemRunnerError)?;
        self.stranded_items()
    }

    /// Keeps `item-stranded` for each item in progress that nothing works on, with the way out; it moves no item.
    fn stranded_items(&mut self) -> Result<()> {
        for stranded in self.store.stranded_items(STRANDED_IDLE_S)? {
            let item = stranded.item;
            let why = format!(
                "#{item} is in progress with no task: `headwork backlog retry {item}`; if that is refused, `headwork \
                 backlog block {item} --reason decision --note <why>`, then `headwork backlog later {item}`"
            );
            self.standing(
                &format!("item-stranded:{item}"),
                FindingId::ItemStranded,
                None,
                Status::Standing,
                &serde_json::json!({ "item": item, "why": why }),
                Some(&why),
            )?;
        }
        self.sweep(FindingId::ItemStranded)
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

    /// Opens the `For you` feature check of each numbered headwork item that merged 30 days ago (`docs/feature-test.md`).
    fn feature_checks(&mut self) -> Result<()> {
        let env = self.env();
        let now = self.store.instant_ago(0)?;
        let Some(now_s) = self.store.epoch_of(&now)? else {
            return Ok(());
        };
        let opened = super::feature_check::open_due(self.store, env, now_s)?;
        for (item, error) in opened.errors {
            let what = format!("the check of #{item} was not opened: {error:#}");
            let cannot_run = super::host_cannot_run(&error);
            self.failed(&format!("feature-checks:{item}"), None, cannot_run, &what)?;
        }
        Ok(())
    }

    /// Pushes the "Needs you" digest once a day (`docs/backlog.md`) through the host notification the findings use. A host
    /// that cannot be run sends nothing and logs nothing, so the next tick tries again.
    fn digest(&mut self) -> Result<()> {
        let env = self.env();
        let actor = self.actor();
        super::digest::push_due(self.store, env.config, actor, |text| {
            match env.host.notify(text) {
                Err(error) if error.cannot_run() => Err(error.into()),
                Ok(()) | Err(_) => Ok(()),
            }
        })
        .map(drop)
    }

    /// Pushes each new line of me-studio's push outbox (`[machine] push_outbox`, `docs/video-flow.md`) to the phone: the
    /// host notification. The cursor is the id of the last line sent, kept as the event `push-outbox-sent`; it moves only
    /// after the host notification went out, so a failure retries that line at the next tick: delivery is at least once, a
    /// line may be told twice, never lost. A missing file is quiet; a host that cannot be run sends nothing and moves nothing.
    fn push_outbox(&mut self) -> Result<()> {
        let env = self.env();
        let Some(path) = env.config.machine.push_outbox.as_deref() else {
            return Ok(());
        };
        if env.config.machine.push == headwork_core::config::PushMode::None {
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
                return Err(anyhow::Error::from(error).context(format!(
                    "the push of outbox line {} failed; it is retried by the next tick",
                    entry.id
                )));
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

    /// Checks for migration notes that wait for this machine when the daily check is due; fetches each repository's default
    /// branch but never runs a step. Every other pass touches no repository for notes: a note surfaces here once a day and
    /// after an update ([`super::migrate::check_pending`]).
    fn migration_check(&mut self) -> Result<()> {
        if !self.store.migrations_check_due()? {
            return Ok(());
        }
        let env = self.env();
        let actor = self.actor();
        let errors = super::migrate::check_pending(self.store, env.home, env.config, actor)?;
        for key in &errors {
            self.report.lines.push(Line {
                rule: FindingId::TickError,
                task: None,
                status: Status::Standing,
                detail: key.clone(),
            });
        }
        self.seen
            .entry(FindingId::TickError)
            .or_default()
            .extend(errors);
        for key in self.store.open_finding_keys(FindingId::MigrationPending)? {
            self.report.lines.push(Line {
                rule: FindingId::MigrationPending,
                task: None,
                status: Status::Standing,
                detail: key,
            });
        }
        Ok(())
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
        if !self.pass.runs(name)
            || (self.env().home.is_confined() && MACHINE_STAGES.contains(&name))
        {
            return Ok(());
        }
        let spawns_before = headwork_adapters::spawns::started();
        let began = std::time::Instant::now();
        let result = stage(self);
        self.report.stages.push(StageTime {
            stage: name.to_owned(),
            ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            spawns: headwork_adapters::spawns::started().saturating_sub(spawns_before),
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => self.failed(
                &format!("stage:{name}"),
                None,
                super::host_cannot_run(&error),
                &format!("{error:#}"),
            ),
        }
    }

    /// Climbs the [`ExitMode::Outside`] ladder for a session whose `claude` still runs in a known pane, before the tick
    /// ends it. Returns whether `claude` left on its own; `false` when there was no one to ask or the host cannot be run.
    fn exit_claude(&mut self, id: TaskId, session: &SessionRow) -> Result<bool> {
        let Some(target) = ExitTarget::of_session(self.env().home, Some(id), session) else {
            return Ok(false);
        };
        match super::exit::ask_one(self.store, self.env(), ExitMode::Outside, &target) {
            Ok(asked) => Ok(asked.left()),
            Err(error) if super::host_cannot_run(&error) => {
                self.failed("exit", Some(id), true, &format!("{error:#}"))?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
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

    /// Starts again every task whose session did not start in time, and fails one whose last try ([`watch::START_TRIES`]) did
    /// not either.
    ///
    /// The session is the one test: an error the host or the launcher gave before decides nothing. A try has
    /// [`watch::start_wait`] from its last sign of life ([`Store::start_silent_s`]), so neither a slow host nor a launcher
    /// that comes up late uses up its time. What a try left is ended, and gone, before the next begins. While dispatch may
    /// not run, the lead of a part is not back or the host does not answer, the task waits as it is.
    fn starts(&mut self) -> Result<()> {
        let ids = self.store.tasks_in(TaskState::Spawning)?;
        self.each_task("starts", &[], ids, Self::start)
    }

    fn start(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        if task.state != TaskState::Spawning {
            return Ok(());
        }
        let session = self.current_start(id)?;
        let Some(session) = session else {
            return self.preparing(&task);
        };
        let attempt = self.start_attempt(id)?;
        if self.waiting_on_trust(id)? {
            if lost::local_cause(self.env().home, &session).is_none() {
                return Ok(());
            }
            let surface = SurfaceId(session.host_surface.clone().unwrap_or_default());
            self.retire_trust_ask(id, &session.id, &surface)?;
        }
        if self.start_overdue(&session, attempt)?.is_none() {
            return Ok(());
        }
        let last_try =
            self.over_sandbox() || self.trust_declined(id)? || attempt >= watch::START_TRIES;
        if !last_try
            && (!super::dispatch::may_dispatch(self.store)?
                || super::resume::waiting_for_lead(self.store, &task)?.is_some()
                || super::place::refused(self.store, self.env(), &task).is_some())
        {
            return Ok(());
        }
        self.env().host.ping()?;
        if self.store.task(id)?.state != TaskState::Spawning {
            return Ok(());
        }
        let Some(silent) = self.start_overdue(&session, attempt)? else {
            return Ok(());
        };
        self.end_start(&task, &session)?;
        if self.store.task(id)?.state != TaskState::Spawning {
            return Ok(());
        }
        let error = self
            .store
            .session_event(&session.id, "launch-error")?
            .and_then(|data| data.get("error")?.as_str().map(str::to_owned));
        if last_try {
            return self.start_failed(&task, silent, error.as_deref());
        }
        self.start_again(&task, silent, error.as_deref())
    }

    /// The seconds try number `attempt` has been without a sign of life, when that is longer than it may be.
    fn start_overdue(&self, session: &SessionRow, attempt: u32) -> Result<Option<u64>> {
        let silent = self.store.start_silent_s(&session.id)?.unwrap_or_default();
        Ok(watch::start_timed_out(silent, attempt, &self.limits).then_some(silent))
    }

    /// The session of the task's current start: its newest, unless that is from before the start or its retry began, which
    /// means the worktree is still being made.
    fn current_start(&self, id: TaskId) -> Result<Option<SessionRow>> {
        let began = self
            .store
            .transition_event_id(id, TaskState::Spawning)?
            .max(self.store.last_task_event_id(id, EVENT_LAUNCH_RETRY)?);
        let Some(session) = self.store.session_of(id)? else {
            return Ok(None);
        };
        let recorded = self
            .store
            .session_event_id(&session.id, "session-recorded")?;
        Ok((recorded > began).then_some(session))
    }

    /// Fails a task whose start recorded no session within [`PREPARE_LIMIT_S`]: whoever made its worktree is gone. It gets
    /// no further try, which would trust a half-made folder.
    fn preparing(&mut self, task: &Task) -> Result<()> {
        let age = self
            .store
            .seconds_since_transition_to(task.id, TaskState::Spawning)?
            .unwrap_or_default();
        let age = self
            .store
            .seconds_since_event(task.id, EVENT_LAUNCH_RETRY)?
            .map_or(age, |retried| retried.min(age));
        if age < PREPARE_LIMIT_S {
            return Ok(());
        }
        self.start_failed(task, age, Some("its worktree was never finished"))
    }

    /// The number of the task's current try, from 1: one more than the `launch-retry` events since it last moved to `spawning`.
    fn start_attempt(&self, id: TaskId) -> Result<u32> {
        let began = self.store.transition_event_id(id, TaskState::Spawning)?;
        let retried = self
            .store
            .task_events_after(id, EVENT_LAUNCH_RETRY, began)?;
        Ok(retried.saturating_add(1))
    }

    /// Whether the user answered the trust ask of the task with [`DONT_TRUST_FOLDER`], which ends the session on purpose.
    fn trust_declined(&self, id: TaskId) -> Result<bool> {
        Ok(self
            .store
            .topic_ask(id, TRUST_DONE)?
            .is_some_and(|ask| ask.answer.as_deref() == Some(DONT_TRUST_FOLDER)))
    }

    /// Ends what a start without a session left: its processes, its recorded pane, and any pane that carries the task's
    /// label, since a host that answered with an error may have made one.
    ///
    /// # Errors
    ///
    /// Fails when a process of the start still runs afterwards, so the task is never started beside it.
    fn end_start(&mut self, task: &Task, session: &SessionRow) -> Result<()> {
        self.end_session(task.id, task.shape, session)?;
        if !super::close::wait_until(LAUNCHER_AFTER_EXIT, || {
            !session_procs::any_runs(self.env().home, session)
        }) {
            bail!(
                "{} was not started again: a process of its last start still runs",
                task.name
            );
        }
        let actor = self.actor();
        self.store
            .set_session_state(&session.id, SessionState::Gone, actor)?;
        let label = super::label(task);
        for pane in self.env().host.panes()? {
            if pane.running && pane.label == label {
                self.env().host.close_surface(&pane.surface)?;
            }
        }
        Ok(())
    }

    fn start_again(&mut self, task: &Task, age: u64, error: Option<&str>) -> Result<()> {
        let detail = serde_json::json!({ "after_s": age, "error": error });
        self.store.append_event(
            self.actor(),
            Some(task.id),
            None,
            EVENT_LAUNCH_RETRY,
            &detail,
        )?;
        let opened = super::open::open(self.store, self.env(), task, self.env().home.claude_dir())?;
        if let Opened::Failed { error } = opened {
            return self.note_start_failed(task, age, Some(&error));
        }
        self.applied(FindingId::LaunchRetry, Some(task.id), detail)
    }

    fn start_failed(&mut self, task: &Task, age: u64, error: Option<&str>) -> Result<()> {
        let actor = self.actor();
        self.store
            .transition(task.id, &Trigger::SpawnTimedOut, actor)?;
        self.note_start_failed(task, age, error)
    }

    fn note_start_failed(&mut self, task: &Task, age: u64, error: Option<&str>) -> Result<()> {
        self.applied(
            FindingId::SpawnTimeout,
            Some(task.id),
            serde_json::json!({ "after_s": age, "error": error }),
        )
    }

    /// At any hour, with the machine in normal mode, an interrupted task whose session was lost is resumed once as a crash
    /// resume does; lost again within an hour, it is asked about instead ([`Self::needs_you`]), as is one whose session
    /// ended by itself, unless its work is finished, which closes it. A reviewer whose review is still open is resumed
    /// however its session ended. Leads and plain tasks come before parts; a part whose lead is not back is
    /// skipped without a trace and tried again on a later tick. The machine mode is read again before each task, so a park
    /// that starts meanwhile stops the loop.
    fn auto_resumes(&mut self) -> Result<()> {
        if self.over_sandbox() || !ResumeOccasion::Tick.resumes_after_crash() {
            return Ok(());
        }
        let mut ids = self.store.tasks_by_age(TaskState::Interrupted)?;
        ids.sort_by_cached_key(|&id| {
            self.store
                .task(id)
                .ok()
                .and_then(|task| task.shape.parent().map(|lead| (lead, id)))
        });
        self.each_task("auto-resumes", &[], ids, Self::auto_resume)
    }

    fn auto_resume(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        let machine = self.store.machine_mode()?;
        if machine == MachineMode::Normal && self.close_ended(&task)? {
            return Ok(());
        }
        if !super::dispatch::may_dispatch(self.store)?
            || reopening(self.store, &task)? != Reopening::Due
            || self.store.room_refusal(id)?.is_some()
        {
            return Ok(());
        }
        self.env().host.ping()?;
        let resumed = super::resume::resume_interrupted(self.store, self.env(), &task, machine)?;
        if matches!(resumed.outcome, TaskOutcome::Skipped { .. }) {
            return Ok(());
        }
        let detail = serde_json::to_value(&resumed.outcome)?;
        self.store
            .append_event(self.actor(), Some(id), None, EVENT_AUTO_RESUME, &detail)?;
        self.applied(FindingId::AutoResume, Some(id), detail)
    }

    /// Settles running jobs whose process is gone and starts again the ones a machine loss killed.
    ///
    /// Waits while the machine is not in normal mode, which a park or resume owns. See `jobs::refresh`.
    fn lost_jobs(&mut self) -> Result<()> {
        if self.over_sandbox() || self.store.machine_mode()? != MachineMode::Normal {
            return Ok(());
        }
        super::jobs::note_survivors(self.store, self.actor())?;
        let refreshed = super::jobs::refresh_each(self.store, self.actor())?;
        for (job, error) in refreshed.errors {
            let key = format!("lost-jobs:{}", job.id);
            self.error(&key, job.task_id, &format!("job {}: {error:#}", job.label))?;
        }
        if !super::dispatch::may_dispatch(self.store)? {
            return Ok(());
        }
        let shell = self.env().shell();
        for (job, outcome) in
            super::jobs::restart_lost(self.store, &shell, self.env().exe, self.actor())?
        {
            let task = job.task_id;
            let detail =
                serde_json::json!({ "job": job.id, "label": job.label, "outcome": outcome });
            self.store
                .append_event(self.actor(), task, None, EVENT_JOB_LOST_RESTART, &detail)?;
            if !outcome.starts_with(super::jobs::STARTED_AGAIN) {
                self.notify(&format!(
                    "the tick could not bring job `{}` back after the machine loss: {outcome}.",
                    job.label
                ));
            }
        }
        Ok(())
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
        for (id, surface) in self.store.live_task_surfaces()? {
            let result = self.trust_prompt(id, surface);
            self.settle_task("trust-prompts", &[FindingId::TrustPrompt], id, result)?;
        }
        self.sweep(FindingId::TrustPrompt)
    }

    fn trust_prompt(&mut self, id: TaskId, surface: String) -> Result<()> {
        let Some(session) = self.store.session_of(id)? else {
            return Ok(());
        };
        let starting = session.state == SessionState::Starting
            || (session.state == SessionState::Live
                && self.store.task(id)?.state == TaskState::Spawning);
        let surface = SurfaceId(surface);
        if !starting {
            self.retire_trust_ask(id, &session.id, &surface)?;
            return Ok(());
        }
        let screen = match self.env().host.read_screen(&surface, 40) {
            Ok(screen) => screen,
            Err(error) if error.is_unknown() => return Ok(()),
            Err(error) if error.cannot_run() => return Err(error.into()),
            Err(error) => {
                self.error(
                    &format!("trust-screen:{}", session.id),
                    Some(id),
                    &error.to_string(),
                )?;
                return Ok(());
            }
        };
        if !watch::trust_prompt(&screen.text) {
            self.retire_trust_ask(id, &session.id, &surface)?;
            return Ok(());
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
                self.failed(
                    &format!("trust-key:{}", session.id),
                    Some(id),
                    error.cannot_run(),
                    &error.to_string(),
                )?;
                return Ok(());
            }
            self.store.set_ask_topic(ask.id, TRUST_DONE)?;
            drop(self.env().host.clear_blocked(&surface));
            self.show_state(&session.id);
            return Ok(());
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
            self.show_state(&session.id);
        }
        self.standing(
            &format!("trust-prompt:{}", session.id),
            FindingId::TrustPrompt,
            Some(id),
            Status::Standing,
            &serde_json::json!({ "dir": slashed(&dir) }),
            Some(&question),
        )?;
        Ok(())
    }

    fn show_state(&self, session: &str) {
        let env = self.env();
        super::sidebar::send(self.store, env.config, env.host, env.home.root(), session);
    }

    fn sidebar(&mut self) -> Result<()> {
        let env = self.env();
        let failed = super::sidebar::resend(self.store, env.config, env.host, env.home.root())?;
        for (session, error) in failed {
            let cannot_run = super::host_cannot_run(&error);
            let message = format!("{error:#}");
            self.failed(&format!("sidebar:{session}"), None, cannot_run, &message)?;
        }
        Ok(())
    }

    /// Retires a task's waiting `trust` ask, clears its pane's blocked state and sends the session's new state: the dialog is
    /// gone.
    fn retire_trust_ask(&mut self, id: TaskId, session: &str, surface: &SurfaceId) -> Result<()> {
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
            self.show_state(session);
        }
        Ok(())
    }

    fn end_session(
        &mut self,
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
            let task = self.store.task(id)?;
            if let Err(error) = self.close_place(&task, shape, workspace.as_ref(), &surface)
                && !super::is_unknown(&error)
            {
                if !super::host_cannot_run(&error) {
                    return Err(error);
                }
                self.failed("close-place", Some(id), true, &format!("{error:#}"))?;
            }
        }
        Ok(())
    }

    fn close_place(
        &self,
        task: &Task,
        shape: TaskShape<TaskId>,
        workspace: Option<&WorkspaceId>,
        surface: &SurfaceId,
    ) -> Result<()> {
        if !super::close::skip_foreign(self.store, self.env(), task, surface)?
            && surface_present(self.env().host, workspace, surface)?
        {
            super::close::close_surface_or_workspace(self.env(), shape, workspace, surface)?;
            super::place::record_host_events(
                self.store,
                self.env().host,
                self.actor(),
                Some(task.id),
            )?;
        }
        Ok(())
    }

    fn lost_sessions(&mut self) -> Result<()> {
        if self.store.machine_mode()? == MachineMode::Parking {
            return Ok(());
        }
        let before = self.store.last_event_id()?;
        let mut lost_now = 0_usize;
        let mut ids = Vec::new();
        for state in RUNNING {
            ids.extend(self.store.tasks_in(state)?);
        }
        let stepped = self.each_task("lost-sessions", &[], ids, |run, id| {
            run.lost_session(id, &mut lost_now)
        });
        if lost_now >= 2 {
            self.store.append_event(
                self.actor(),
                None,
                None,
                EVENT_MACHINE_LOSS,
                &serde_json::json!({ "cause": "tasks-lost", "lost": lost_now, "since_event": before }),
            )?;
        }
        stepped
    }

    fn lost_session(&mut self, id: TaskId, lost_now: &mut usize) -> Result<()> {
        let Some(session) = self.store.session_of(id)? else {
            return Ok(());
        };
        let Some(cause) = self.lost_cause(id, &session)? else {
            return Ok(());
        };
        let state = self.store.task(id)?.state;
        if !lost::mark(self.store, self.env(), id, &session, cause)? {
            return Ok(());
        }
        *lost_now += 1;
        self.applied(
            FindingId::PaneLost,
            Some(id),
            serde_json::json!({ "from": state, "lost": cause.as_str() }),
        )
    }

    fn lost_cause(&mut self, id: TaskId, session: &SessionRow) -> Result<Option<LostCause>> {
        if let Some(cause) = lost::local_cause(self.env().home, session) {
            return Ok(Some(cause));
        }
        if let Some(surface) = session.host_surface.as_deref() {
            let part = self.store.task(id)?.shape.is_part();
            let workspace = session
                .host_workspace
                .as_deref()
                .filter(|_| !part)
                .map(|w| WorkspaceId(w.to_owned()));
            let surface = SurfaceId(surface.to_owned());
            match surface_not_lost(self.env().host, workspace.as_ref(), &surface) {
                Ok(false) => return Ok(Some(LostCause::Pane)),
                Ok(true) => {}
                Err(error) if super::is_unknown(&error) => {}
                Err(error) if super::host_cannot_run(&error) => {
                    self.failed("lost", Some(id), true, &format!("{error:#}"))?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    fn titles(&mut self) -> Result<()> {
        for (id, error) in super::title::reassert(self.store, self.env())? {
            self.settle_task("titles", &[], id, Err(error))?;
        }
        Ok(())
    }

    /// Lets the host touch every session headwork made that no client has attached to yet, and records what the host
    /// did as events. Hosts with nothing to touch do nothing.
    fn session_touches(&mut self) -> Result<()> {
        let env = self.env();
        let touched = env.host.touch_untouched();
        super::place::record_host_events(self.store, env.host, env.actor, None)?;
        touched?;
        Ok(())
    }

    /// Keeps one `hidden-session` finding per host session this process cannot reach, naming the live sessions recorded
    /// in it, and tells the user once.
    fn hidden_sessions(&mut self) -> Result<()> {
        for unread in self.env().host.unread_sessions()? {
            self.error(
                &format!("session:{}", unread.session),
                None,
                &format!(
                    "the Zellij session `{}` cannot be read: {}",
                    unread.session, unread.reason
                ),
            )?;
        }
        let hidden = self.env().host.unreachable_sessions()?;
        let places = self.store.live_places()?;
        for session in hidden {
            let detail = HiddenSession::of(&session, &places);
            let is_new = self.standing(
                &format!("hidden-session:{}", session.name()),
                FindingId::HiddenSession,
                None,
                Status::Standing,
                &serde_json::to_value(&detail)?,
                None,
            )?;
            if is_new {
                self.notify_finding(FindingId::HiddenSession, &detail.notice());
            }
        }
        self.sweep(FindingId::HiddenSession)
    }

    fn orphan_panes(&mut self) -> Result<()> {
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
        if self.env().host.unread_sessions()?.is_empty() {
            self.sweep(FindingId::OrphanPane)?;
        }
        Ok(())
    }

    fn pull_requests(&mut self) -> Result<()> {
        let urls = self.pr_urls_to_look_up()?;
        self.t.git.prefetch_prs(&urls);
        let closing = self.store.tasks_in(TaskState::Closing)?;
        self.each_task("pr-items", &[], closing, |run, id| {
            let task = run.store.task(id)?;
            if !task.in_main {
                run.name_items(&task)?;
            }
            Ok(())
        })?;
        for state in super::prs::LOOKED_UP_STATES {
            let ids = self.store.tasks_in(state)?;
            self.each_task("pull-requests", &[], ids, Self::pull_request)?;
        }
        Ok(())
    }

    fn pull_request(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        if task.in_main {
            return Ok(());
        }
        if let Err(error) = self.reconcile_pr(&task) {
            self.failed(
                &format!("pr:{}", task.name),
                Some(id),
                super::host_cannot_run(&error),
                &format!("{error:#}"),
            )?;
        }
        Ok(())
    }

    /// The recorded pull requests, not merged yet, of the tasks the stage looks up and of the dependencies that still wait for
    /// a merge: all the host is asked about in this pass.
    fn pr_urls_to_look_up(&self) -> Result<Vec<String>> {
        let mut ids = self.store.unsettled_dependencies()?;
        for state in super::prs::LOOKED_UP_STATES {
            ids.extend(self.store.tasks_in(state)?);
        }
        Ok(super::prs::urls_to_look_up(self.store, &ids))
    }

    fn pr_comments(&mut self) -> Result<()> {
        let config = &self.env().config.pr_comments;
        let polled = super::pr_comments::poll(self.store, self.t.git, config, self.actor())?;
        self.comment_failures(polled.failures)?;
        let env = self.env();
        let actor = self.actor();
        let typed = super::pr_comments::type_new(self.store, env, actor)?;
        self.comment_failures(typed.failures)?;
        if self.over_sandbox() {
            return Ok(());
        }
        let config = &env.config.pr_comments;
        let relaunched = super::pr_comments::relaunch_ended(self.store, env, config, actor)?;
        self.comment_failures(relaunched.failures)?;
        let followed = super::pr_comments::follow_up(self.store, env, actor)?;
        self.comment_failures(followed.failures)?;
        Ok(())
    }

    fn comment_failures(&mut self, failures: Vec<super::pr_comments::Failure>) -> Result<()> {
        for failure in failures {
            self.failed(
                &failure.key,
                failure.task,
                failure.host_cannot_run,
                &failure.message,
            )?;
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
            if moved == Some(FindingId::PrMerged) && task.keep {
                self.rearm_review_plan(task)?;
            }
            self.name_items(task)?;
        }
        Ok(())
    }

    /// Plans the next pull request's review of a keep task again, at the level its planned review ran at, once a pull
    /// request merged and no plan stands. Nothing is re-planned when the plan was last ended by the user's flags, a broken
    /// flow or an empty review rather than used by a requested review.
    fn rearm_review_plan(&mut self, task: &Task) -> Result<()> {
        if self.store.task(task.id)?.review_plan.is_some() {
            return Ok(());
        }
        let events = self.store.events(headwork_store::EventFilter {
            task: Some(task.id),
            limit: 5000,
        })?;
        let level = events
            .iter()
            .rev()
            .find(|event| {
                matches!(
                    event.kind.as_str(),
                    "review-planned" | "flags-set" | "review-empty-dropped"
                )
            })
            .filter(|event| event.kind == "review-planned" && event.data.get("review").is_some())
            .and_then(|event| event.data.get("level")?.as_u64())
            .and_then(|number| u8::try_from(number).ok())
            .and_then(headwork_core::review::Level::from_number);
        let Some(level) = level else {
            return Ok(());
        };
        let actor = self.actor();
        self.store.set_review_plan(
            task.id,
            Some(level),
            headwork_core::DecidedBy::Judged,
            actor,
        )?;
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
            analysis_unfinished: super::analysis::unfinished(self.store, id)?,
            go: super::close::close_go(self.store, self.env().config, task, true)?,
        })
    }

    fn merged_grace(&mut self) -> Result<()> {
        let ids = self.store.tasks_in(TaskState::Merged)?;
        self.each_task(
            "merged-grace",
            &[FindingId::MergedGrace],
            ids,
            Self::merged_grace_one,
        )?;
        self.sweep(FindingId::MergedGrace)
    }

    fn merged_grace_one(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        let age = self.store.task_age_s(id)?;
        let session = match self.store.session_of(id)? {
            Some(session)
                if matches!(session.state, SessionState::Starting | SessionState::Live) =>
            {
                let clock = self.store.session_clock(&session.id)?;
                MergedSession::Live {
                    idle_s: clock.idle_age_s,
                }
            }
            Some(_) | None => MergedSession::Gone,
        };
        if task.keep || !watch::merged_grace_over(age, session, &self.limits) {
            return Ok(());
        }
        let mut facts = self.close_facts(&task, CloseCause::GraceElapsed)?;
        let key = format!("merged-grace:{}", task.name);
        if !self.acts(TickStage::MergedGrace) {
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
            return Ok(());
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
                return Ok(());
            }
            facts.report_sent = true;
        }
        let actor = self.actor();
        match self.store.transition(id, &Trigger::Close(facts), actor) {
            Ok(_) => {}
            Err(StoreError::Refused { refusal, .. }) => {
                if session == MergedSession::Gone || age >= self.limits.merged_idle {
                    self.note_refusal(id, &refusal);
                }
                return Ok(());
            }
            Err(_) => return Ok(()),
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
        )
    }

    /// Keeps a refusal only the user can settle for [`Self::needs_you`].
    fn note_refusal(&mut self, id: TaskId, refusal: &headwork_core::Refusal) {
        if settled_by(refusal) == SettledBy::User {
            self.refused
                .insert(id, NotClosed::Stands(refusal.to_string()));
        }
    }

    /// The notice of a finished task that is still open, unless the user is asked about it instead.
    fn unless_asked<'t>(&self, id: TaskId, text: &'t str) -> Option<&'t str> {
        (!self.refused.contains_key(&id)).then_some(text)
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
        let item = super::outputs::item_of(self.store, task, None, false)?.id;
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

    /// Closes through the checked close of the `done` tool each working task whose newest report is `done` and whose session
    /// idled for `[watch] merged_grace_min` minutes with no pull request or review open; a refusal stands as the finding
    /// `reported-idle` with its reason.
    fn reported_done(&mut self) -> Result<()> {
        let ids = self.store.tasks_in(TaskState::Working)?;
        self.each_task(
            "reported-done",
            &[FindingId::ReportedIdle],
            ids,
            Self::reported_done_one,
        )?;
        self.sweep(FindingId::ReportedIdle)
    }

    fn reported_done_one(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        if task.keep || !self.acts(TickStage::ReportedDone) {
            return Ok(());
        }
        let Some(age) = self.store.done_report_age_s(id)? else {
            return Ok(());
        };
        let open_pr = self
            .store
            .recorded_prs(id)?
            .iter()
            .any(|pr| pr.state == PullState::Open.as_str());
        if open_pr || self.store.open_review(id)?.is_some() {
            return Ok(());
        }
        let session = match self.store.session_of(id)? {
            Some(session)
                if matches!(session.state, SessionState::Starting | SessionState::Live) =>
            {
                let clock = self.store.session_clock(&session.id)?;
                MergedSession::Live {
                    idle_s: clock.idle_age_s,
                }
            }
            Some(_) | None => MergedSession::Gone,
        };
        if !watch::merged_grace_over(age, session, &self.limits) {
            return Ok(());
        }
        let env = self.env();
        match super::close::begin_own_close(self.store, env, self.t.git, id) {
            Ok(()) => {
                self.applied(
                    FindingId::ReportedDone,
                    Some(id),
                    serde_json::json!({ "age_s": age }),
                )?;
                self.notify_finding(
                    FindingId::ReportedDone,
                    &format!(
                        "the tick began closing {} after it reported done and went idle.",
                        task.name
                    ),
                );
            }
            Err(error) => {
                let why = format!("{error:#}");
                if (session == MergedSession::Gone || age >= self.limits.merged_idle)
                    && let Some(refusal) = error.downcast_ref::<headwork_core::Refusal>()
                {
                    self.note_refusal(id, refusal);
                }
                let text = format!(
                    "{} reported done {} min ago and is still open ({why})",
                    task.name,
                    age / 60
                );
                self.standing(
                    &format!("reported-idle:{}", task.name),
                    FindingId::ReportedIdle,
                    Some(id),
                    Status::Standing,
                    &serde_json::json!({ "age_s": age, "why": why }),
                    self.unless_asked(id, &text),
                )?;
            }
        }
        Ok(())
    }

    /// Raises the standing finding `merged-idle` for each task whose pull request merged more than `[watch]
    /// merged_idle_min` minutes ago and that is still open, with the reasons the merged-grace close did not take it.
    fn merged_idle(&mut self) -> Result<()> {
        let ids = self.store.tasks_in(TaskState::Merged)?;
        self.each_task(
            "merged-idle",
            &[FindingId::MergedIdle],
            ids,
            Self::merged_idle_one,
        )?;
        self.sweep(FindingId::MergedIdle)
    }

    fn merged_idle_one(&mut self, id: TaskId) -> Result<()> {
        let age = self.store.merged_age_s(id)?;
        if age < self.limits.merged_idle {
            return Ok(());
        }
        let task = self.store.task(id)?;
        if task.keep {
            return Ok(());
        }
        let facts = self.close_facts(&task, CloseCause::GraceElapsed)?;
        let reasons = merged_idle_reason(
            self.acts(TickStage::MergedGrace),
            headwork_core::apply(&task.snapshot(), &Trigger::Close(facts))
                .err()
                .map(|refusal| refusal.to_string()),
        );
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
            self.unless_asked(id, &text),
        )?;
        Ok(())
    }

    fn closing(&mut self) -> Result<()> {
        if self.acts(TickStage::DroppedClose) {
            let mut dropped = self.store.tasks_in(TaskState::Dropped)?;
            dropped.sort_by_cached_key(|&id| {
                (
                    self.store
                        .task(id)
                        .map_or(true, |task| !task.shape.is_part()),
                    id,
                )
            });
            let rules = [FindingId::LeftoverProcess];
            self.each_task("dropped-close", &rules, dropped, Self::begin_dropped_close)?;
        }
        let ids = self.store.tasks_in(TaskState::Closing)?;
        self.each_task(
            "closing",
            &[FindingId::LeftoverProcess],
            ids,
            Self::close_one,
        )?;
        self.sweep(FindingId::LeftoverProcess)
    }

    fn begin_dropped_close(&mut self, id: TaskId) -> Result<()> {
        self.store.task(id)?;
        let actor = self.actor();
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
        Ok(())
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
            if let Some(session) = session.filter(|_| self.acts(TickStage::ClosingSession)) {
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
        let report = if report.pending.is_some() && self.settle_worktree(id)? {
            finish(self.store, self.env(), id)?
        } else {
            report
        };
        if let Some(pending) = report.pending {
            self.refused.insert(id, NotClosed::Stands(pending));
        }
        Ok(())
    }

    /// Parts that lost their lead (`orphan-part`) and parts whose tab the user moved out of the lead's workspace
    /// (`stray-tab`). Both are reported, never acted on: headwork does not move a tab back.
    fn parts(&mut self) -> Result<()> {
        let mut ids = Vec::new();
        for state in TaskState::ALL {
            if !matches!(state, TaskState::Closing | TaskState::Closed) {
                ids.extend(self.store.tasks_in(*state)?);
            }
        }
        let rules = [FindingId::OrphanPart, FindingId::StrayTab];
        self.each_task("parts", &rules, ids, Self::part)?;
        self.sweep(FindingId::OrphanPart)?;
        self.sweep(FindingId::StrayTab)
    }

    fn part(&mut self, id: TaskId) -> Result<()> {
        let part = self.store.task(id)?;
        let TaskShape::Part { parent } = part.shape else {
            return Ok(());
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
        if RUNNING.contains(&part.state) {
            self.stray_tab(&part, parent)?;
        }
        Ok(())
    }

    /// Fails every open review whose reviewer part could not be started or reopened (`docs/review-flows.md`, "When the
    /// reviewer part dies"), and tells its lead. A failed review of a lead that is still open stands as `review-failed`
    /// until the lead gets a newer review or ends.
    fn reviews(&mut self) -> Result<()> {
        let env = self.env();
        let watched = super::review_watch::watch(self.store, env)?;
        for (id, error) in &watched.errors {
            self.failed(
                &format!("review-watch:{id}"),
                None,
                super::host_cannot_run(error),
                &format!("{error:#}"),
            )?;
        }
        for failed in watched.failed {
            let text = failed.notice();
            let detail = serde_json::json!({
                "review": failed.review.id,
                "part": failed.part.name.to_string(),
                "message": text,
            });
            self.applied(FindingId::ReviewFailed, Some(failed.lead.id), detail)?;
            self.tell_lead(&failed.lead, &text);
        }
        self.asking_reviews(env)?;
        self.review_leftovers(env)?;
        for review in self.store.failed_reviews()? {
            let result = self.failed_review(&review);
            self.settle_task(
                "reviews",
                &[FindingId::ReviewFailed],
                review.task_id,
                result,
            )?;
        }
        self.sweep(FindingId::ReviewFailed)
    }

    fn failed_review(&mut self, review: &ReviewRow) -> Result<()> {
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
            return Ok(());
        }
        self.standing(
            &format!("review-failed:{}", review.id),
            FindingId::ReviewFailed,
            Some(lead.id),
            Status::Standing,
            &serde_json::json!({ "review": review.id, "lead": lead.name.to_string() }),
            Some(&format!(
                "Review {} of {} failed: its reviewer could not be started or brought back. Ask for a new review \
                 or go on without one",
                review.id, lead.name
            )),
        )
        .map(drop)
    }

    /// Closes the reviewer parts of finished reviews that did not close themselves, and ends the reviews left `requested`
    /// too long, so neither holds the lead's `done` (`review_leftovers`).
    fn review_leftovers(&mut self, env: &Env<'_>) -> Result<()> {
        let leftovers = super::review_leftovers::tidy(self.store, env)?;
        for (id, error) in &leftovers.errors {
            self.failed(
                &format!("review-leftovers:{id}"),
                None,
                super::host_cannot_run(error),
                &format!("{error:#}"),
            )?;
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
        for ended in leftovers.ended {
            let text = ended.notice();
            let detail = serde_json::json!({
                "review": ended.review.id,
                "message": text,
                "outcome": ended.outcome,
                "why": ended.why,
            });
            self.applied(FindingId::ReviewNeverStarted, Some(ended.lead.id), detail)?;
            self.tell_lead(&ended.lead, &text);
        }
        Ok(())
    }

    /// Settles every review an older build left in `asking`, on every tick: disputes
    /// no longer ask the user, so each asked finding is kept, one finding at a time so the digest can list it.
    fn asking_reviews(&mut self, env: &Env<'_>) -> Result<()> {
        let watched = super::review_watch::settle_asking(self.store, env)?;
        for (id, error) in &watched.errors {
            self.failed(
                &format!("review-asking:{id}"),
                None,
                super::host_cannot_run(error),
                &format!("{error:#}"),
            )?;
        }
        for settled in watched.settled {
            if let Some(surface) = self
                .store
                .session_of(settled.part.id)?
                .and_then(|session| session.host_surface)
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
        super::review_settle::type_line(self.store, self.env(), lead, text);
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
    /// the main checkout (or its upstream) contains, with nothing uncommitted, is deleted; any other worktree, and a
    /// folder git no longer lists, is tagged `backup/<slug>`, kept, and raised as a finding. Returns whether the
    /// worktree's fate is now settled.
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
        let forgotten = exists && !worktrees.is_registered(&path)?;
        let dirty = exists && !forgotten && worktrees.is_dirty(&path)?;
        let merged = worktrees.is_merged(&branch)?;
        if merged && !dirty && !forgotten {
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
        let why = if forgotten {
            "git no longer counts it as a worktree and it still holds files"
        } else if dirty {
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

    /// The folders of the tasks that hold or may hold one; a task whose folder cannot be worked out is left out and recorded
    /// as `tick-error:live-dirs:<id>`.
    fn live_dirs(&mut self) -> Result<Vec<(PathBuf, Task)>> {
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
            let ids = self.store.tasks_in(state)?;
            self.each_task("live-dirs", &[], ids, |run, id| {
                let task = run.store.task(id)?;
                if !task.in_main {
                    out.push((run.env().task_dir(&task)?, task));
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    fn gates(&mut self) -> Result<()> {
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

    /// Takes asks nobody can answer any more away, then, in a full pass, reminds once of each that waits for `[watch]
    /// ask_remind_min`. A reminder that reached nobody is tried again on the next full pass.
    fn asks(&mut self) -> Result<()> {
        let actor = self.actor();
        self.store.supersede_asks_of_closed(actor)?;
        self.store.supersede_dead_session_asks(actor)?;
        if self.pass == Pass::Fast {
            return Ok(());
        }
        for ask in self.store.overdue_asks(self.limits.ask_remind)? {
            if !watch::ask_due(ask.age_s, ask.since_notified_s, &self.limits) {
                continue;
            }
            let result = self.remind_ask(&ask);
            match ask.task_id {
                Some(id) => self.settle_task("asks", &[], id, result)?,
                None => result?,
            }
        }
        Ok(())
    }

    fn remind_ask(&mut self, ask: &WaitingAsk) -> Result<()> {
        let who = match ask.task_id {
            Some(id) => self.name(id)?,
            None => "headwork".to_owned(),
        };
        if !self.delivered(&format!(
            "{who} has waited {} min for your answer: {}",
            ask.age_s / 60,
            ask.question
        )) {
            return Ok(());
        }
        self.store.mark_ask_notified(ask.id)?;
        self.applied(
            FindingId::AskStale,
            ask.task_id,
            serde_json::json!({ "ask": ask.id.0, "age_s": ask.age_s }),
        )
    }

    /// The update reminder: when a poll is due ([`headwork_core::update::poll_due`]) asks GitHub for the newest release and
    /// raises `update-available` when it is newer than the installed build, once per release; the tick installs nothing.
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
        let actor = self.actor();
        let reminded = updates::remind(
            self.t.watch,
            env.home,
            env.config,
            self.store,
            actor,
            updates::now_ms(),
        )?;
        if let Some(found) = &reminded
            && found.is_new
            && let Some(available) = found.available
        {
            self.notify_finding(
                FindingId::UpdateAvailable,
                &format!(
                    "headwork {} is available (installed {}): ask the desk to update, or type `! headwork update`",
                    available.tag(),
                    found.installed.tag()
                ),
            );
        }
        self.report.update = reminded;
        Ok(())
    }

    /// Restarts each quiet desk and console that runs an older build than the installed one (`docs/hot-reload.md`).
    fn desk_reload(&mut self) -> Result<()> {
        let env = self.env();
        for outcome in
            super::desk_reload::restart_stale(self.store, env, self.t.updates, updates::now_ms())?
        {
            if let super::desk_reload::Outcome::Failed {
                session,
                message,
                host_cannot_run,
            } = outcome
            {
                let key = format!("desk-restart:{session}");
                self.failed(&key, None, host_cannot_run, &message)?;
            }
        }
        Ok(())
    }

    fn waiting(&mut self) -> Result<()> {
        let actor = self.actor();
        let rechecked = super::waiting::recheck_all(self.store, self.t.slots, actor)?;
        for (id, error) in rechecked.errors {
            self.settle_task("waiting", &[], id, Err(error))?;
        }
        Ok(())
    }

    /// Tells the user, once a day at most, of each queued task whose dependency is gone and never merges.
    fn dead_dependencies(&mut self) -> Result<()> {
        let ids = self.store.tasks_in(TaskState::Queued)?;
        self.each_task(
            "dead-dependencies",
            &[FindingId::DeadDependency],
            ids,
            Self::dead_dependency,
        )?;
        self.sweep(FindingId::DeadDependency)
    }

    fn dead_dependency(&mut self, id: TaskId) -> Result<()> {
        let task = self.store.task(id)?;
        let Some(gone) = self.store.gone_dependency(&task)? else {
            return Ok(());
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
        Ok(())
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
            self.report.started = pump(self.store, self.env())?;
            let errored: Vec<(TaskId, String, bool)> = self
                .report
                .started
                .iter()
                .filter_map(|pumped| pumped.outcome.errored())
                .collect();
            for (id, error, cannot_run) in errored {
                self.failed(&format!("queue:{id}"), Some(id), cannot_run, &error)?;
            }
        }
        Ok(())
    }
}
