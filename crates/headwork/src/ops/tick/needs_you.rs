//! The stage `needs_you`: one question to the user for each task headwork cannot bring back or finish by itself
//! (`headwork_core::needs_you`; `docs/operations.md`, "Questions of headwork's own").
//!
//! It runs last in a full pass, so every stage had its try. It finds the trouble of each task from the store, keeps exactly
//! one ask open for it, takes an ask away whose trouble is over, and tells the user: a notification, and one line in the
//! newest desk when that sits at an empty prompt. What reached nobody is tried again on the next pass.

use std::collections::BTreeMap;

use anyhow::Result;
use headwork_adapters::host::{Key, SurfaceId};
use headwork_core::needs_you::{
    CLOSE_STUCK_S, Choice, LASTING_S, Reason, SETTLE_S, SettledBy, TOMORROW_S, Topic, Trouble,
    desk_line, last_line, options, settled_by,
};
use headwork_core::watch::idle_prompt;
use headwork_core::{AskState, FindingId, MachineMode, RecapKind, Role, SessionState, TaskState};
use headwork_store::{LastingError, NeedsYouAsk, SessionRow, Store, SupersedeReason, Task, TaskId};

use super::{NotClosed, Reopening, Run, lost_not_ended, reopening};
use crate::ops::{console, needs_you, place, session_procs};

/// Seconds a desk must have made no move before a line is typed into it.
const DESK_IDLE_S: u64 = 60;

/// A trouble and the task it is about; none for one about a stage of the tick.
type Found = (Option<TaskId>, Trouble);

impl Run<'_, '_> {
    /// Asks, retires and tells, in that order. While the machine parks or resumes, that owns every task.
    pub(super) fn needs_you(&mut self) -> Result<()> {
        if self.store.machine_mode()? != MachineMode::Normal {
            return Ok(());
        }
        let found = self.troubles()?;
        self.retire_asks(&found)?;
        for (task, trouble) in found {
            self.ask_user(task, &trouble)?;
        }
        self.tell_of_asks()
    }

    /// At most one trouble per task, the one its state shows before an error a stage met with it, and those of no task.
    fn troubles(&mut self) -> Result<Vec<Found>> {
        let mut found: Vec<Found> = Vec::new();
        for state in [
            TaskState::Failed,
            TaskState::Interrupted,
            TaskState::Closing,
            TaskState::Merged,
            TaskState::Working,
        ] {
            for id in self.store.tasks_in(state)? {
                match self.trouble_of(id) {
                    Ok(Some(trouble)) => found.push((Some(id), trouble)),
                    Ok(None) => {}
                    Err(error) => self.settle_task("needs-you", &[], id, Err(error))?,
                }
            }
        }
        for (task, trouble) in self.lasting_errors()? {
            if task.is_none() || !found.iter().any(|(known, _)| *known == task) {
                found.push((task, trouble));
            }
        }
        Ok(found)
    }

    fn trouble_of(&self, id: TaskId) -> Result<Option<Trouble>> {
        let task = self.store.task(id)?;
        if self.store.open_review_of_part(id)?.is_some() {
            return Ok(None);
        }
        let Some(mark) = self.store.transition_event_id(id, task.state)? else {
            return Ok(None);
        };
        let made = |reason, detail: Option<String>, choices: &[Choice]| Trouble {
            topic: Topic {
                reason,
                marks: vec![mark],
            },
            detail,
            minutes: self.store.task_age_s(id).unwrap_or_default() / 60,
            choices: choices.to_vec(),
        };
        Ok(match task.state {
            TaskState::Failed => {
                let choices: &[Choice] =
                    if needs_you::item_to_start_again(self.store, id)?.is_some() {
                        &[Choice::StartAgain, Choice::Close, Choice::Leave]
                    } else {
                        &[Choice::Close, Choice::Leave]
                    };
                Some(made(
                    Reason::NotStarted,
                    start_error(self.store, id)?,
                    choices,
                ))
            }
            TaskState::Interrupted => self.stopped(&task)?.map(|(reason, detail)| {
                let choices: &[Choice] = if reason == Reason::CloseRefused {
                    &[Choice::Close, Choice::Reopen, Choice::Leave]
                } else {
                    &[Choice::Reopen, Choice::Close, Choice::Leave]
                };
                made(reason, detail, choices)
            }),
            TaskState::Closing => self.close_stuck(id)?.map(|why| {
                made(
                    Reason::CloseStuck,
                    Some(why),
                    &[Choice::EndAndClose, Choice::Leave],
                )
            }),
            TaskState::Queued
            | TaskState::Spawning
            | TaskState::Working
            | TaskState::NeedsUser
            | TaskState::InReview
            | TaskState::Merged
            | TaskState::Closed
            | TaskState::Dropped
            | TaskState::Parking
            | TaskState::Parked => self.refused.get(&id).and_then(|refused| match refused {
                NotClosed::Waits | NotClosed::Unknown => None,
                NotClosed::Stands(why) => Some(made(
                    Reason::CloseRefused,
                    Some(why.clone()),
                    &[Choice::Close, Choice::Leave],
                )),
            }),
        })
    }

    /// Why an interrupted task stays where it is; none while headwork still brings it back, closes it or waits for its lead.
    fn stopped(&self, task: &Task) -> Result<Option<(Reason, Option<String>)>> {
        let id = task.id;
        let age = self
            .store
            .seconds_since_transition_to(id, TaskState::Interrupted)?
            .unwrap_or_default();
        if age < SETTLE_S {
            return Ok(None);
        }
        if lost_not_ended(self.store, id)? {
            return Ok(match reopening(self.store, task)? {
                Reopening::Never => Some((Reason::LostAgain, None)),
                Reopening::Settling => None,
                Reopening::Due => {
                    if crate::ops::resume::waiting_for_lead(self.store, task)?.is_some() {
                        None
                    } else {
                        place::refused(self.store, self.env(), task)
                            .map(|why| (Reason::CannotReopen, Some(why)))
                    }
                }
            });
        }
        match self.refused.get(&id) {
            Some(NotClosed::Waits | NotClosed::Unknown) => return Ok(None),
            Some(NotClosed::Stands(why)) => {
                return Ok(Some((Reason::CloseRefused, Some(why.clone()))));
            }
            None => {}
        }
        let asked_to_leave = match self.store.session_of(id)? {
            Some(session) => self
                .store
                .session_event_id(&session.id, "exit-asked")?
                .is_some(),
            None => false,
        };
        Ok(if !asked_to_leave {
            Some((Reason::Ended, None))
        } else if age >= LASTING_S {
            Some((Reason::LeftOpen, None))
        } else {
            None
        })
    }

    /// What keeps a closing task open: a process of it after [`CLOSE_STUCK_S`], anything else after [`LASTING_S`].
    fn close_stuck(&self, id: TaskId) -> Result<Option<String>> {
        let age = self.store.task_age_s(id)?;
        if age < CLOSE_STUCK_S {
            return Ok(None);
        }
        let runs = self
            .store
            .session_of(id)?
            .is_some_and(|session| session_procs::any_runs(self.env().home, &session));
        if runs {
            return Ok(Some("a process of it still runs".to_owned()));
        }
        if age < LASTING_S {
            return Ok(None);
        }
        Ok(Some(match self.refused.get(&id) {
            Some(NotClosed::Stands(why)) => why.clone(),
            Some(NotClosed::Waits | NotClosed::Unknown) | None => {
                "its close was not completed".to_owned()
            }
        }))
    }

    /// The tick errors this pass met again that have stood for [`LASTING_S`]. One stage that fails for several tasks, as when
    /// GitHub is down, is one question about the stage, and it stands for all of them until each it was asked about is over.
    /// An error whose own notice names the way out is not asked about. Errors asked about already come first.
    fn lasting_errors(&self) -> Result<Vec<Found>> {
        let seen = self.seen.get(&FindingId::TickError);
        let mut stages: BTreeMap<String, Vec<LastingError>> = BTreeMap::new();
        for error in self.store.lasting_errors(LASTING_S)? {
            if seen.is_some_and(|keys| keys.contains(&error.key))
                && !self.told_errors.contains(&error.key)
            {
                stages
                    .entry(stage_of(&error.key).to_owned())
                    .or_default()
                    .push(error);
            }
        }
        let asked: Vec<(Option<TaskId>, Topic)> = self
            .store
            .error_asks(Choice::Tomorrow.label(), TOMORROW_S)?
            .into_iter()
            .filter_map(|(task, topic)| Some((task, Topic::parse(&topic)?)))
            .collect();
        let mut found = Vec::new();
        let mut fresh = Vec::new();
        for (stage, mut errors) in stages {
            let mut stage_wide = false;
            for (task, topic) in &asked {
                let Some(met) = errors.iter().find(|error| topic.marks.contains(&error.id)) else {
                    continue;
                };
                let trouble = self.error_trouble(*task, topic.clone(), &stage, met)?;
                found.push((*task, trouble));
                stage_wide |= topic.is_stage_wide();
                errors.retain(|error| !topic.marks.contains(&error.id));
            }
            let Some(first) = errors.first().filter(|_| !stage_wide) else {
                continue;
            };
            let several = errors.iter().any(|error| error.task != first.task);
            let topic = Topic {
                reason: Reason::Error,
                marks: if several {
                    errors.iter().map(|error| error.id).collect()
                } else {
                    vec![first.id]
                },
            };
            let task = first.task.filter(|_| !several);
            fresh.push((task, self.error_trouble(task, topic, &stage, first)?));
        }
        found.extend(fresh);
        Ok(found)
    }

    fn error_trouble(
        &self,
        task: Option<TaskId>,
        topic: Topic,
        stage: &str,
        error: &LastingError,
    ) -> Result<Trouble> {
        let closing = match task {
            Some(id) => self.store.task(id)?.state == TaskState::Closing,
            None => false,
        };
        let choices: &[Choice] = match task {
            Some(_) if closing => &[Choice::Leave, Choice::EndAndClose, Choice::Tomorrow],
            Some(_) => &[Choice::Leave, Choice::Tomorrow, Choice::Close],
            None => &[Choice::Leave, Choice::Tomorrow],
        };
        let detail = if topic.is_stage_wide() {
            format!(
                "{stage}, for {} tasks or places: {}",
                topic.marks.len(),
                error.error
            )
        } else {
            error.error.clone()
        };
        Ok(Trouble {
            topic,
            detail: Some(detail),
            minutes: error.open_s / 60,
            choices: choices.to_vec(),
        })
    }

    /// Takes away each waiting ask whose trouble is over. One of a task this pass could not look at stays, and so does one about
    /// a merged task that only the user can let close, though its session moved again: the go is missing all the same.
    fn retire_asks(&mut self, found: &[Found]) -> Result<()> {
        let actor = self.actor();
        for ask in self.store.needs_you_asks()? {
            let stands = found
                .iter()
                .any(|(_, trouble)| trouble.topic.text() == ask.topic);
            let unsure = ask.task.is_some_and(|task| self.unsure.contains(&task));
            if !stands && !unsure && !self.still_needs_go(&ask)? {
                self.store
                    .supersede_ask(ask.id, ask.task, actor, SupersedeReason::QuestionGone)?;
            }
        }
        Ok(())
    }

    fn still_needs_go(&self, ask: &NeedsYouAsk) -> Result<bool> {
        let (Some(id), Some(topic)) = (ask.task, Topic::parse(&ask.topic)) else {
            return Ok(false);
        };
        let task = self.store.task(id)?;
        Ok(topic.reason == Reason::CloseRefused
            && task.state == TaskState::Merged
            && needs_you::still_stands(self.store, &topic, Some(&task))?)
    }

    /// Opens the ask of a trouble unless it was asked already, or its task has another question open.
    fn ask_user(&mut self, task: Option<TaskId>, trouble: &Trouble) -> Result<()> {
        let topic = trouble.topic.text();
        if let Some(known) = self.store.topic_state(&topic)? {
            let again = match known.state {
                AskState::Pending | AskState::Open => false,
                AskState::Superseded => true,
                AskState::Answered | AskState::Expired => {
                    known.answer.as_deref().and_then(Choice::of) == Some(Choice::Tomorrow)
                        && known.answered_s.is_some_and(|age| age >= TOMORROW_S)
                }
            };
            if !again {
                return Ok(());
            }
        }
        let (who, last) = match task {
            Some(id) => {
                let asked = self.store.needs_you_asks()?;
                if self.store.has_waiting_ask(id)? || asked.iter().any(|ask| ask.task == Some(id)) {
                    return Ok(());
                }
                let recap = self
                    .store
                    .latest_recap_of_kind(id, RecapKind::Session)?
                    .map(|recap| recap.body);
                (self.name(id)?, recap)
            }
            None => ("headwork".to_owned(), None),
        };
        let question = trouble.question(&who, last.as_deref().and_then(last_line));
        let actor = self.actor();
        let ask = self.store.open_topic_ask(
            task,
            &topic,
            &question,
            &options(&trouble.choices),
            actor,
        )?;
        self.applied(
            FindingId::NeedsYou,
            task,
            serde_json::json!({ "ask": ask.0, "reason": trouble.topic.reason.word() }),
        )
    }

    /// Tells the user of each waiting ask no notice of which reached anybody yet, and the newest desk of each no desk was
    /// told of.
    fn tell_of_asks(&mut self) -> Result<()> {
        let asks = self.store.needs_you_asks()?;
        for ask in asks.iter().filter(|ask| !ask.notified) {
            if self.delivered(&needs_you::notice(ask)) {
                self.store.mark_ask_notified(ask.id)?;
            }
        }
        let untold: Vec<&NeedsYouAsk> = asks.iter().filter(|ask| !ask.desk_told).collect();
        if untold.is_empty() {
            return Ok(());
        }
        let Some(desk) = console::live_sessions(self.store, Role::Desk)?
            .into_iter()
            .next()
        else {
            return Ok(());
        };
        self.tell_desk(&desk, &untold)
    }

    /// Types one line into the desk's pane when it sits at an empty prompt with no turn, dialog or question open. The line is
    /// recorded once the host took its text, so a failed Enter never types it twice.
    fn tell_desk(&mut self, desk: &SessionRow, asks: &[&NeedsYouAsk]) -> Result<()> {
        let Some(surface) = desk.host_surface.clone().map(SurfaceId) else {
            return Ok(());
        };
        let key = format!("desk-line:{}", desk.id);
        let before = self.store.last_move(&desk.id)?;
        if !self.desk_rests(desk)? {
            return Ok(());
        }
        let screen = match self.env().host.read_screen(&surface, 60) {
            Ok(screen) => screen,
            Err(error) if error.is_unknown() => return Ok(()),
            Err(error) => {
                return self.failed(&key, None, error.cannot_run(), &error.to_string());
            }
        };
        if !idle_prompt(&screen)
            || self.store.last_move(&desk.id)? != before
            || !self.desk_rests(desk)?
        {
            return Ok(());
        }
        let ids: Vec<i64> = asks.iter().map(|ask| ask.id.0).collect();
        if let Err(error) = self.env().host.send_text(&surface, &desk_line(&ids)) {
            return self.failed(&key, None, error.cannot_run(), &error.to_string());
        }
        let actor = self.actor();
        for ask in asks {
            self.store.note_desk_told(ask.id, &desk.id, actor)?;
        }
        if let Err(error) = self.env().host.send_key(&surface, Key::Enter) {
            let text = format!("the line was typed but Enter failed: {error}");
            return self.failed(&key, None, error.cannot_run(), &text);
        }
        for ask in asks {
            self.store.mark_ask_notified(ask.id)?;
        }
        Ok(())
    }

    /// Whether the desk is live, asks nothing and made no move for [`DESK_IDLE_S`].
    fn desk_rests(&self, desk: &SessionRow) -> Result<bool> {
        let live = self
            .store
            .session(&desk.id)?
            .is_some_and(|(row, _)| row.state == SessionState::Live);
        let clock = self.store.session_clock(&desk.id)?;
        Ok(live
            && clock.idle_age_s.unwrap_or(clock.started_age_s) >= DESK_IDLE_S
            && !self.store.session_waiting_marked(&desk.id)?
            && !self.store.ask_open(&desk.id, None)?)
    }

    /// Closes an interrupted task whose session ended by itself after its work was finished: merged, or reported `done` with
    /// no pull request open. Returns whether it is closing now; a refusal is kept for [`Self::needs_you`], which asks only
    /// when nothing that still runs settles it.
    ///
    /// # Errors
    ///
    /// Fails when the look at the task fails, as while GitHub is down: that is a tick error, no reason to ask at once.
    pub(super) fn close_ended(&mut self, task: &Task) -> Result<bool> {
        let id = task.id;
        if task.keep
            || lost_not_ended(self.store, id)?
            || self.store.open_review_of_part(id)?.is_some()
            || !self.is_finished(task)?
        {
            return Ok(false);
        }
        if self.store.open_review(id)?.is_some() {
            self.refused.insert(id, NotClosed::Waits);
            return Ok(false);
        }
        self.refused.insert(id, NotClosed::Unknown);
        if !self.store.report_sent(id)? {
            self.report_from_pr(task)?;
        }
        let Err(error) =
            crate::ops::close::begin_ended_close(self.store, self.env(), self.t.git, task)
        else {
            self.refused.remove(&id);
            return Ok(true);
        };
        let refusal = error.downcast::<headwork_core::Refusal>()?;
        let refused = match settled_by(&refusal) {
            SettledBy::Itself => NotClosed::Waits,
            SettledBy::Session | SettledBy::User => NotClosed::Stands(refusal.to_string()),
        };
        self.refused.insert(id, refused);
        Ok(false)
    }

    fn is_finished(&self, task: &Task) -> Result<bool> {
        let prs = self.store.recorded_prs(task.id)?;
        let any = |state: headwork_adapters::git::PrState| {
            prs.iter().any(|pr| pr.state == state.as_str())
        };
        if any(headwork_adapters::git::PrState::Open) {
            return Ok(false);
        }
        Ok(task.state_before_park == Some(TaskState::Merged)
            || any(headwork_adapters::git::PrState::Merged)
            || self.store.done_report_age_s(task.id)?.is_some())
    }
}

/// The stage a `tick-error` key names: `closing` of `tick-error:closing:12`.
fn stage_of(key: &str) -> &str {
    let key = key.strip_prefix("tick-error:").unwrap_or(key);
    key.split_once(':').map_or(key, |(stage, _)| stage)
}

/// The error the task's last start met: the one its launch logged, else the one the tick failed it with.
fn start_error(store: &Store, id: TaskId) -> Result<Option<String>> {
    let began = store.transition_event_id(id, TaskState::Spawning)?;
    if store.last_task_event_id(id, "launch-error")? <= began {
        return Ok(store
            .last_task_event_data(id, "finding")?
            .filter(|data| {
                data.get("rule").and_then(serde_json::Value::as_str)
                    == Some(FindingId::SpawnTimeout.as_str())
            })
            .and_then(|data| data.pointer("/detail/error")?.as_str().map(str::to_owned)));
    }
    Ok(store
        .last_task_event_data(id, "launch-error")?
        .and_then(|data| data.get("error")?.as_str().map(str::to_owned)))
}
