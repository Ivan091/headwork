//! The cycles of an improvement loop (`loop_cycle`): the start and end a loop's session asks for, and the user's answer
//! that lets a stopped loop go on.
//!
//! The decision is [`headwork_core::loop_cycle::check_start`], made by the store in the transaction that writes the row. Here
//! are the steps around it: the git host is asked first, so a pull request merged a moment ago does not refuse the start,
//! and a loop that stops has its item blocked as `decision`. Only the user clears a streak: with the ask headed `Loop`,
//! whose question is the one the refusal gave, or by unblocking the item.

use anyhow::{Context, Result, bail};
use headwork_adapters::git::{GitHost, PrState};
use headwork_core::Actor;
use headwork_core::backlog::{BlockReason, LinkedTask, Target};
use headwork_core::guard::ask::plain_label;
use headwork_core::loop_cycle::{
    CHANGE_GOAL, CycleOutcome, LOOP_GOAL_HEADER, LOOP_HEADER, LOOP_OPTIONS, LoopAnswer, LoopStop,
    StartRefusal,
};
use headwork_store::{CycleEnd, CycleStart, Store, StoreError, Task};
use serde_json::{Value, json};

use super::Env;
use super::standing::{KeepVia, ReleaseVia};

/// The worker tool of a loop's session.
pub const LOOP_TOOL: &str = "loop_cycle";

/// The event of the user picking another goal for a stopped loop (`n`, its last cycle): the next ask headed `Loop goal` names it.
pub const EVENT_LOOP_GOAL_WANTED: &str = "loop-goal-wanted";

/// The change a cycle picks.
#[derive(Debug, Clone, Copy)]
pub struct Pick<'a> {
    /// The change.
    pub pick: &'a str,
    /// Why that one.
    pub why: &'a str,
    /// The alternatives it skips.
    pub skipped: &'a [String],
}

/// How the open cycle ends.
#[derive(Debug, Clone, Copy)]
pub struct Ending<'a> {
    /// The outcome.
    pub outcome: CycleOutcome,
    /// Its pull request.
    pub pr: Option<&'a str>,
    /// The metric now.
    pub metric: Option<f64>,
}

/// One answered question of an ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The question.
    pub question: String,
    /// Its header.
    pub header: String,
    /// The option picked, or what the user typed.
    pub answer: String,
}

/// Starts the next cycle of the loop `task` runs.
///
/// # Errors
///
/// Fails with the refusal's reason; one that stops the loop also blocks its item as `decision` and gives the ask to put to
/// the user. Fails when a pull request of the loop cannot be looked up, or the store fails.
pub fn start(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    session: &str,
    task: &Task,
    pick: Pick<'_>,
) -> Result<Value> {
    for (name, text) in [("pick", pick.pick), ("why", pick.why)] {
        if text.trim().is_empty() {
            bail!("`{name}` is empty");
        }
    }
    refresh_prs(store, env, git, task)
        .context("cannot tell whether a pull request of the loop is still open")?;
    let skipped = pick.skipped.join("; ");
    let started = store.start_loop_cycle(
        &CycleStart {
            task: task.id,
            session: Some(session),
            pick: pick.pick.trim(),
            why: pick.why.trim(),
            skipped: Some(skipped.as_str()).filter(|text| !text.trim().is_empty()),
        },
        env.config.improvement,
        env.actor,
    );
    match started {
        Ok(cycle) => Ok(json!({
            "cycle": cycle.n,
            "item": cycle.item_id,
            "goal": task.loop_spec.as_ref().map(headwork_core::backlog::LoopSpec::goal),
            "next": "make this one change, one pull request, then call `loop_cycle` with `action` `end`",
        })),
        Err(StoreError::LoopStart(StartRefusal::Stopped(stop))) => {
            let item = store.loop_item(task.id)?;
            let blocked = block(store, env, task, item, &stop)?;
            bail!("loop cycle refused: {stop}. {blocked} {}", ask_text(&stop));
        }
        Err(error) => Err(error.into()),
    }
}

/// Ends the open cycle of the loop `task` runs.
///
/// # Errors
///
/// Fails when no cycle is open, when a `merged` one names no pull request that the git host calls merged or misses the metric,
/// or when the git host or the store fails.
pub fn end(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    session: &str,
    task: &Task,
    ending: Ending<'_>,
) -> Result<Value> {
    if ending.metric.is_some_and(|value| !value.is_finite()) {
        bail!("`metric_value` is not a finite number");
    }
    if let (CycleOutcome::Merged, Some(url)) = (ending.outcome, ending.pr) {
        let state = git.pr_by_url(url)?.map(|pr| pr.state);
        if state != Some(PrState::Merged) {
            bail!(
                "{url} is {}, not merged: end the cycle as `merged` only after the merge",
                state.map_or("unknown to the git host", PrState::as_str)
            );
        }
    }
    let cycle = store.end_loop_cycle(
        &CycleEnd {
            task: task.id,
            session: Some(session),
            outcome: ending.outcome,
            pr: ending.pr,
            metric: ending.metric,
        },
        env.actor,
    )?;
    Ok(json!({
        "cycle": cycle.n,
        "item": cycle.item_id,
        "outcome": cycle.outcome,
        "next": "start the next cycle with `loop_cycle` `start`; it is refused while a pull request of the loop is open",
    }))
}

/// Asks the git host about the pull requests of the loop: the task's own, and those of its parts and of earlier tasks of its
/// item that may still be open.
fn refresh_prs(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, task: &Task) -> Result<()> {
    super::prs::lookup(store, env, git, task)?;
    for other in store.loop_tasks_with_prs(task.id)? {
        let other = store.task(other)?;
        super::prs::lookup(store, env, git, &other)?;
    }
    Ok(())
}

/// Blocks the item of a loop that stopped, unless it is blocked already, and says where it stands.
fn block(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    item: i64,
    stop: &LoopStop,
) -> Result<String> {
    if store.backlog_item(item)?.draft.status.block().is_none() {
        super::backlog::block(
            store,
            env,
            Some(task.id),
            item,
            BlockReason::Decision,
            Some(&format!("the loop stopped: {stop}")),
        )?;
    }
    Ok(format!("#{item} is blocked: the user decides."))
}

fn ask_text(stop: &LoopStop) -> String {
    format!(
        "Ask once with `AskUserQuestion` (a `PushNotification` just before), header `{LOOP_HEADER}`, this question word for \
         word: \"{}\", options {}. Only the user's answer clears the stop.",
        stop.question(),
        LOOP_OPTIONS.map(|option| format!("`{option}`")).join(", ")
    )
}

/// Acts on the user's answers to the asks headed `Loop` and `Loop goal` of a stopped loop, and returns what to tell its session;
/// `None` when no question was one of them.
///
/// `Go on` clears the streak and unblocks the item, `Release the loop` releases the standing session, `Change the goal` leaves
/// the loop stopped until an ask headed `Loop goal` is answered, whose answer becomes the goal. The user's own words change
/// nothing, and so does an answer to a question other than the one the refusal gave.
///
/// # Errors
///
/// Fails when the store fails.
pub fn record_answers(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    answered: &[Answered],
) -> Result<Option<String>> {
    if task.loop_spec.is_none() {
        return Ok(None);
    }
    let headed = |header: &str| {
        answered
            .iter()
            .find(|one| one.header.trim().eq_ignore_ascii_case(header))
    };
    let (stop_answer, goal_answer) = (headed(LOOP_HEADER), headed(LOOP_GOAL_HEADER));
    if stop_answer.is_none() && goal_answer.is_none() {
        return Ok(None);
    }
    let Some(stop) = standing_stop(store, env, task)? else {
        return Ok(None);
    };
    if let Some(goal) = goal_answer {
        return take_goal(store, env, task, &goal.answer).map(Some);
    }
    let Some(given) = stop_answer else {
        return Ok(None);
    };
    if given.question.trim() != stop.question() {
        return Ok(Some(format!(
            "headwork: the loop stays stopped, since the question was not the one it gave. {}",
            ask_text(&stop)
        )));
    }
    let told = match LoopAnswer::of(&given.answer) {
        Some(LoopAnswer::GoOn) => {
            go_on(store, env, task, None)?;
            "headwork: the user lets the loop go on: the streak is cleared and the item unblocked. Start the next cycle with \
             `loop_cycle` `start`."
                .to_owned()
        }
        Some(LoopAnswer::ChangeGoal) => {
            store.append_event(
                Actor::User,
                Some(task.id),
                None,
                EVENT_LOOP_GOAL_WANTED,
                &json!({ "n": last_cycle(store, task)? }),
            )?;
            format!(
                "headwork: the loop stays stopped until it has another goal. Ask with `AskUserQuestion`, header \
                 `{LOOP_GOAL_HEADER}`, with at least two concrete goals as options; the user's pick or own words become the goal."
            )
        }
        Some(LoopAnswer::Release) => {
            super::standing::release(store, Actor::User, task.id, ReleaseVia::Ask)?;
            unblock(store, env, task)?;
            "headwork: the user released this loop: keep is cleared and no new cycle starts. Finish what is open, then close \
             yourself with `done`."
                .to_owned()
        }
        None => format!(
            "headwork: the user answered in their own words, which leave the loop stopped. Do what they say; to go on, ask \
             again. {}",
            ask_text(&stop)
        ),
    };
    Ok(Some(told))
}

/// Lets a stopped loop go on when the user unblocks its item from a plain terminal, the console or the desk, `reason` being why
/// the item was blocked; a no-op for any other actor, block or item.
///
/// # Errors
///
/// Fails when the store fails.
pub fn unblocked_by_user(
    store: &mut Store,
    env: &Env<'_>,
    item: i64,
    reason: Option<BlockReason>,
) -> Result<()> {
    if reason != Some(BlockReason::Decision) || KeepVia::of_actor(env.actor).is_none() {
        return Ok(());
    }
    let Some(linked) = store.backlog_item(item)?.task.filter(LinkedTask::is_live) else {
        return Ok(());
    };
    let task = store.task(headwork_store::TaskId(linked.id))?;
    if standing_stop(store, env, &task)?.is_some() {
        store.continue_loop(task.id, None, env.config.improvement, env.actor)?;
    }
    Ok(())
}

fn standing_stop(store: &Store, env: &Env<'_>, task: &Task) -> Result<Option<LoopStop>> {
    match store.loop_stop(task.id, env.config.improvement) {
        Ok(stop) => Ok(stop),
        Err(StoreError::NotALoop(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn last_cycle(store: &Store, task: &Task) -> Result<Option<u32>> {
    let item = store.loop_item(task.id)?;
    Ok(store.loop_cycles(item)?.last().map(|cycle| cycle.n))
}

fn take_goal(store: &mut Store, env: &Env<'_>, task: &Task, answer: &str) -> Result<String> {
    let wanted = store
        .last_task_event_data(task.id, EVENT_LOOP_GOAL_WANTED)?
        .and_then(|data| data.get("n").and_then(Value::as_u64));
    if wanted.is_none() || wanted != last_cycle(store, task)?.map(u64::from) {
        return Ok(format!(
            "headwork: the goal stays as it is: ask headed `{LOOP_GOAL_HEADER}` only after the user picked `{CHANGE_GOAL}`."
        ));
    }
    let goal = plain_label(answer);
    if goal.is_empty() {
        return Ok("headwork: the answer names no goal; the loop stays stopped.".to_owned());
    }
    go_on(store, env, task, Some(&goal))?;
    Ok(format!(
        "headwork: the loop's goal is now: {goal}. The streak is cleared and the item unblocked. Start the next cycle with \
         `loop_cycle` `start`."
    ))
}

fn go_on(store: &mut Store, env: &Env<'_>, task: &Task, goal: Option<&str>) -> Result<()> {
    store.continue_loop(task.id, goal, env.config.improvement, Actor::User)?;
    unblock(store, env, task)
}

fn unblock(store: &mut Store, env: &Env<'_>, task: &Task) -> Result<()> {
    let item = store.loop_item(task.id)?;
    let blocked = store
        .backlog_item(item)?
        .draft
        .status
        .block()
        .is_some_and(|block| block.reason == BlockReason::Decision);
    if blocked {
        let env = Env {
            actor: Actor::User,
            ..*env
        };
        super::backlog::move_item(store, &env, None, item, Target::Unblock, None)?;
    }
    Ok(())
}
