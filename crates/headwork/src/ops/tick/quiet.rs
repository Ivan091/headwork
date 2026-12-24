//! The stage `quiet`: what happens to a worker that sits quiet, from the one table of `headwork_core::quiet`
//! (`docs/quiet-workers.md`).
//!
//! The open `stuck` finding of a session is the record of its stall. A pass finds the cause, asks
//! [`next_step`] what is due and types the line or tells the user. Hooks of the session run at the same time, so its last
//! move is read before its clock, and everything is read once more right before a line is typed.

use anyhow::Result;
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::quiet::{Group, LINE_AFTER_S, QuietWorker, Stall, Step, frees_place, next_step};
use headwork_core::reap::Proc;
use headwork_core::slots::WaitFacts;
use headwork_core::stuck::{ReviewView, StuckCause, StuckFacts, StuckVerdict};
use headwork_core::watch::{Screen, TickStage, idle_prompt};
use headwork_core::{FindingId, PullState, SessionState, TaskState};
use headwork_store::{EVENT_NUDGE, SessionRow, Task, TaskId, stuck_key};

use super::{Run, Status};
use crate::ops::rules::fnv1a;
use crate::ops::{update, waiting, wake};

/// The event of a push about a quiet session, with its `cause` word, `text` and whether it was told `again`.
const EVENT_QUIET_PUSH: &str = "quiet-push";

/// The word of a finding older builds raised for a freed place; the stage clears those still open.
const RETIRED_IDLE_SLOT: &str = "idle-slot";

/// Quiet seconds after which a session with only gated jobs gives up its place.
const fn gated_free_after_s(state: TaskState) -> u64 {
    if matches!(state, TaskState::InReview) {
        60 * 60
    } else {
        30 * 60
    }
}

/// What the store and the processes say about one quiet session on one look.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    task: Task,
    session: String,
    surface: Option<String>,
    last_move: i64,
    idle_s: u64,
    busy: WaitFacts,
    cause: StuckCause,
    live_part: bool,
    held_by_user: bool,
}

impl Look {
    /// Whether the worker can act or something will wake it.
    const fn group(&self) -> Group {
        self.cause.group_beside(self.live_part)
    }

    /// The cause as the finding and the push show it.
    fn verdict(&self) -> StuckVerdict {
        let mut verdict = self.cause.verdict();
        verdict.acts = self.group() == Group::Act;
        verdict.state = Some(self.task.state);
        verdict
    }

    /// Whether nothing happened between this look and the `later` one that a line typed now would run into.
    fn still_holds(&self, later: &Self) -> bool {
        self.session == later.session
            && self.surface == later.surface
            && self.task.state == later.task.state
            && self.last_move == later.last_move
            && self.idle_s <= later.idle_s
            && self.cause == later.cause
            && self.live_part == later.live_part
            && !later.held_by_user
    }
}

fn now_s() -> u64 {
    update::now_ms() / 1000
}

impl Run<'_, '_> {
    /// One look at every running session. Nothing is judged while the host is down: a push due by then goes out on the first
    /// pass after it answers.
    pub(super) fn quiet(&mut self) -> Result<()> {
        if !self.report.host_up || !self.acts(TickStage::Quiet) {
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
            for id in self.store.tasks_in(state)? {
                if let Err(error) = self.quiet_task(id, &procs) {
                    if let Some(session) = self.store.session_of(id)? {
                        self.keep_stall(&session.id);
                    }
                    self.error(&format!("quiet:{id}"), Some(id), &format!("{error:#}"))?;
                }
            }
        }
        let actor = self.actor();
        self.store
            .resolve_retired_findings(RETIRED_IDLE_SLOT, actor)?;
        self.sweep(FindingId::Stuck)
    }

    fn quiet_task(&mut self, id: TaskId, procs: &dyn Fn() -> Vec<Proc>) -> Result<()> {
        let Some(session) = self.store.session_of(id)? else {
            return Ok(());
        };
        if session.state != SessionState::Live {
            return Ok(());
        }
        let last_move = self.store.last_move(&session.id)?;
        let detail = self.store.finding_detail(&stuck_key(&session.id))?;
        let known = detail
            .as_deref()
            .and_then(|detail| serde_json::from_str::<StuckVerdict>(detail).ok())
            .and_then(|verdict| verdict.stall);
        let moved = known
            .as_ref()
            .is_some_and(|stall| stall.last_move != last_move);
        let idle_s = self.store.session_clock(&session.id)?.idle_age_s;
        let rests = known.is_some() || idle_s.is_some_and(|idle| idle >= LINE_AFTER_S);
        if moved || !rests {
            self.store.clear_screen_sample(&session.id)?;
            return self.unmark_idle(&session.id);
        }
        let Some(look) = self.look(id, &session, last_move, procs)? else {
            self.keep_stall(&session.id);
            return self.unmark_idle(&session.id);
        };
        if look.cause.left_to_stand(look.task.keep) {
            return self.unmark_idle(&session.id);
        }
        let screen = self.screen_of(&look)?;
        if let Some(screen) = &screen
            && self.turn_runs(&session.id, screen)?
        {
            self.keep_stall(&session.id);
            return self.unmark_idle(&session.id);
        }
        let now = now_s();
        let group = look.group();
        let mut stall = match known {
            Some(stall) => stall,
            None => Stall::first_seen(
                now,
                look.idle_s,
                last_move,
                group,
                self.store.line_typed_since(
                    &session.id,
                    last_move,
                    look.cause.line(look.task.keep, look.task.merge).as_deref(),
                )?,
            ),
        };
        stall.observe(now, group);
        self.record_stall(&look, &stall)?;
        self.take_step(&look, &mut stall, screen.as_ref(), now, procs)?;
        if look.idle_s >= gated_free_after_s(look.task.state)
            && self.free_gated_slot(look.task.state, &session.id, look.busy)?
        {
            return Ok(());
        }
        let frees = look.task.state != TaskState::Closing
            && frees_place(
                &look.cause,
                stall.age_s(now),
                look.busy.runs_nothing(),
                look.task.keep,
            );
        let actor = self.actor();
        self.store.set_session_idle(&session.id, frees, actor)?;
        Ok(())
    }

    /// The screen of the session's pane; none when it has no pane or the pane cannot be read, which is a tick error. Such
    /// a session takes no line, but its stall goes on and the user is told.
    fn screen_of(&mut self, look: &Look) -> Result<Option<Screen>> {
        let Some(surface) = look.surface.clone().map(SurfaceId) else {
            return Ok(None);
        };
        match self.env().host.read_screen(&surface, 60) {
            Ok(screen) => Ok(Some(screen)),
            Err(error) => {
                self.error(
                    &format!("stuck-screen:{}", look.session),
                    Some(look.task.id),
                    &error.to_string(),
                )?;
                Ok(None)
            }
        }
    }

    fn take_step(
        &mut self,
        look: &Look,
        stall: &mut Stall,
        screen: Option<&Screen>,
        now: u64,
        procs: &dyn Fn() -> Vec<Proc>,
    ) -> Result<()> {
        let step = next_step(&QuietWorker {
            cause: &look.cause,
            stalled_s: stall.age_s(now),
            line_typed: stall.line_at_s.is_some(),
            told_ago_s: stall.told_ago_s(now),
            can_type: screen.is_some_and(idle_prompt) && !look.held_by_user,
            state: look.task.state,
            keep: look.task.keep,
            part: look.task.shape.is_part(),
            live_part: look.live_part,
        });
        match step {
            Some(Step::Nudge) => self.type_line(look, stall, now, procs),
            Some(Step::AskUser) => self.tell_quiet(look, stall, now, false),
            Some(Step::TellAgain) => self.tell_quiet(look, stall, now, true),
            None => Ok(()),
        }
    }

    /// The facts of one look; none for a session that never had a hook event.
    fn look(
        &self,
        id: TaskId,
        session: &SessionRow,
        last_move: i64,
        procs: &dyn Fn() -> Vec<Proc>,
    ) -> Result<Option<Look>> {
        let Some(idle_s) = self.store.session_clock(&session.id)?.idle_age_s else {
            return Ok(None);
        };
        let busy = waiting::busy_facts(self.store, id, &session.id, session.claude_pid, procs)?;
        let facts = self.stuck_facts(id, session, busy)?;
        Ok(Some(Look {
            task: self.store.task(id)?,
            session: session.id.clone(),
            surface: session.host_surface.clone(),
            last_move,
            idle_s,
            busy,
            cause: StuckCause::of(&facts),
            live_part: facts.live_part,
            held_by_user: self.store.session_waiting_marked(&session.id)?
                || self.store.ask_open(&session.id, Some(id))?,
        }))
    }

    /// Whether a turn seems to run: the screen shows no idle prompt and differs from the last look, or was not looked at
    /// before. A dialog, a draft and a frozen turn look the same twice.
    fn turn_runs(&self, session: &str, screen: &Screen) -> Result<bool> {
        let hash = format!("{:016x}", fnv1a(screen.text.as_bytes()));
        let before = self.store.screen_sample(session)?;
        self.store.set_screen_sample(session, &hash)?;
        Ok(!idle_prompt(screen) && before.as_deref() != Some(hash.as_str()))
    }

    /// Types the cause's line and Enter, unless the store says that something changed since the look. The line is recorded
    /// as typed before it is sent and taken back only when the host refused the text, so no failure types it twice.
    fn type_line(
        &mut self,
        look: &Look,
        stall: &mut Stall,
        now: u64,
        procs: &dyn Fn() -> Vec<Proc>,
    ) -> Result<()> {
        let (Some(line), Some(surface)) = (
            look.cause.line(look.task.keep, look.task.merge),
            look.surface.clone().map(SurfaceId),
        ) else {
            return Ok(());
        };
        let id = look.task.id;
        let later = match self.store.session_of(id)? {
            Some(session) if session.state == SessionState::Live => {
                let last_move = self.store.last_move(&session.id)?;
                self.look(id, &session, last_move, procs)?
            }
            Some(_) | None => None,
        };
        if !later.is_some_and(|later| look.still_holds(&later)) {
            return Ok(());
        }
        stall.line_at_s = Some(now);
        self.record_stall(look, stall)?;
        let host = self.env().host;
        let key = format!("quiet-line:{}", look.session);
        if let Err(error) = host.send_text(&surface, &line) {
            stall.line_at_s = None;
            self.record_stall(look, stall)?;
            return self.error(&key, Some(id), &error.to_string());
        }
        let entered = host.send_key(&surface, Key::Enter);
        self.store.append_event(
            self.actor(),
            Some(id),
            Some(&look.session),
            EVENT_NUDGE,
            &serde_json::json!({
                "cause": look.cause.word(), "text": line, "entered": entered.is_ok(), "for_stall": true
            }),
        )?;
        if let Err(error) = entered {
            self.error(
                &key,
                Some(id),
                &format!("the line was typed but Enter failed: {error}"),
            )?;
        }
        Ok(())
    }

    /// Tells the user of the stall, whatever `[notify] push` says.
    fn tell_quiet(&mut self, look: &Look, stall: &mut Stall, now: u64, again: bool) -> Result<()> {
        let verdict = look.verdict();
        let minutes = stall.age_s(now) / 60;
        let quiet = if minutes < 120 {
            format!("{minutes} min")
        } else {
            format!("{} h", minutes / 60)
        };
        let place = if look.task.state == TaskState::Working {
            String::new()
        } else {
            format!(" in {}", look.task.state)
        };
        let line = match (verdict.acts, stall.line_at_s) {
            (true, Some(_)) => " (a line in its pane did not move it)",
            (true, None) | (false, _) => "",
        };
        let text = format!(
            "{}{} has been quiet{place} for {quiet}{line}: {}",
            if again { "Still open: " } else { "" },
            look.task.name,
            verdict.line()
        );
        stall.told_at_s = Some(now);
        self.record_stall(look, stall)?;
        self.store.append_event(
            self.actor(),
            Some(look.task.id),
            Some(&look.session),
            EVENT_QUIET_PUSH,
            &serde_json::json!({ "cause": look.cause.word(), "text": text, "again": again }),
        )?;
        self.push_or_hold(FindingId::Stuck, &text)
    }

    /// Writes the stall into the open `stuck` finding of the session, raising it on the first look.
    fn record_stall(&mut self, look: &Look, stall: &Stall) -> Result<()> {
        let mut verdict = look.verdict();
        verdict.stall = Some(stall.clone());
        let detail = serde_json::to_value(&verdict)?;
        let key = stuck_key(&look.session);
        let listed = self
            .seen
            .get(&FindingId::Stuck)
            .is_some_and(|keys| keys.contains(&key));
        if !listed {
            self.standing(
                &key,
                FindingId::Stuck,
                Some(look.task.id),
                Status::Standing,
                &detail,
                None,
            )?;
        }
        self.store.refresh_finding_detail(&key, &detail)?;
        Ok(())
    }

    /// Keeps the session's open finding, and with it the record of its stall, through a pass that cannot judge it.
    fn keep_stall(&mut self, session: &str) {
        self.seen
            .entry(FindingId::Stuck)
            .or_default()
            .push(stuck_key(session));
    }

    fn unmark_idle(&mut self, session: &str) -> Result<()> {
        let actor = self.actor();
        self.store.set_session_idle(session, false, actor)?;
        Ok(())
    }

    /// Frees the place of a session whose only work is registered jobs that hold a gate class: the gate bounds that work
    /// (`docs/decisions/2026-12-19-gated-jobs-free-their-place.md`). It raises no finding; the next hook event or the end
    /// of the last gated job takes the place back.
    fn free_gated_slot(
        &mut self,
        state: TaskState,
        session: &str,
        busy: WaitFacts,
    ) -> Result<bool> {
        if state == TaskState::Closing || !busy.runs_only_gated_jobs() {
            return Ok(false);
        }
        let actor = self.actor();
        self.store.set_session_idle(session, true, actor)?;
        Ok(true)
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
        let slots = self.t.slots;
        let parts = wake::lead_parts(
            self.store,
            &task,
            merged_pr.is_some() && open_pr.is_none(),
            &|| slots.processes(),
        )?;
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
            live_part: parts.wakes,
            stalled_part: parts.stalled,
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
}
