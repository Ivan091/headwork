//! The cycles of an improvement loop (`loop_cycle`): the start and end a loop's session asks for, and the user's answer
//! that lets a stopped loop go on.
//!
//! The decisions are [`headwork_core::loop_cycle`]'s, made by the store in the transaction that writes them down. Here are
//! the steps around it. The git host is asked about the loop's pull requests only when nothing the store holds refuses the
//! start already. Only the user clears a stop: with the ask headed `Loop`, whose question and options are those the refusal
//! gave, or by taking the stop's block off the item.
//!
//! A pull request the host cannot resolve (its repository was deleted, or this login lost it) would hold the loop for good, so
//! it gets an ask of its own, headed `Loop PR`: only the user knows whether it is over.

use anyhow::{Result, bail};
use headwork_adapters::git::{GitHost, PrState};
use headwork_core::Actor;
use headwork_core::backlog::ends_loop;
use headwork_core::loop_cycle::{
    CHANGE_GOAL, COUNT_CLOSED, CycleOutcome, LOOP_GOAL_HEADER, LOOP_HEADER, LOOP_OPTIONS,
    LOST_PR_HEADER, LOST_PR_OPTIONS, LoopAnswer, LoopStop, RELEASE, StartRefusal, goal_of, picks,
};
use headwork_store::{
    Continued, CycleEnd, CycleStart, EVENT_LOOP_CYCLE_REFUSED, LostHold, StartOutcome, StopBlock,
    Store, Task,
};
use serde_json::{Value, json};

use super::Env;
use super::prs::Lost;
use super::standing::ReleaseVia;

/// The worker tool of a loop's session.
pub const LOOP_TOOL: &str = "loop_cycle";

/// What the session of a loop is told after the user released it.
const RELEASED: &str = "the user released this loop: keep is cleared and no new cycle starts. Finish what is open, then close \
                        yourself with `done`.";

/// The event of a cycle that started although the git host cannot resolve the repository of the loop's branches (`item`, `n`).
pub const EVENT_LOOP_REPOSITORY_LOST: &str = "loop-repository-lost";

/// What a started cycle is told about that.
const REPOSITORY_LOST: &str = "the git host cannot resolve this repository, or this login may not see it: a pull request of the loop \
                               that nobody reported stays unseen, and a new one cannot be opened. Check `gh auth status`; if you \
                               opened one, report it.";

/// One answered question of an ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answered {
    /// The question.
    pub question: String,
    /// Its header.
    pub header: String,
    /// The options it gave.
    pub options: Vec<String>,
    /// The option picked, or what the user typed.
    pub answer: String,
}

/// Starts the next cycle of the loop `task` runs.
///
/// # Errors
///
/// Fails with the refusal's reason; one that stops the loop also gives the ask to put to the user. Fails when a pull request
/// of the loop has to be looked up and cannot be, or the store fails.
pub fn start(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
    start: &CycleStart<'_>,
) -> Result<Value> {
    for (name, text) in [("pick", start.pick), ("why", start.why)] {
        if text.trim().is_empty() {
            bail!("`{name}` is empty");
        }
    }
    let limits = &env.config.loop_limits;
    let host_decides = matches!(
        store.loop_start_refusal(task.id, limits)?,
        None | Some(StartRefusal::OpenPr(_))
    );
    let seen = if host_decides {
        refresh_prs(store, env, git, task)
    } else {
        Ok(Lost::default())
    };
    let lost = match seen {
        Ok(lost) => lost,
        Err(error) => {
            let why =
                format!("cannot tell whether a pull request of the loop is still open: {error:#}");
            store.append_event(
                env.actor,
                Some(task.id),
                start.session,
                EVENT_LOOP_CYCLE_REFUSED,
                &json!({ "item": store.loop_item(task.id)?, "why": why }),
            )?;
            bail!("loop cycle refused: {why}");
        }
    };
    let gone: Vec<String> = lost
        .prs
        .into_iter()
        .filter(|pr| pr.state == PrState::Open.as_str())
        .map(|pr| pr.url)
        .collect();
    match store.start_loop_cycle(start, limits, env.actor)? {
        StartOutcome::Started(cycle) => {
            let mut reply = json!({
                "cycle": cycle.n,
                "item": cycle.item_id,
                "goal": task.loop_spec.as_ref().map(headwork_core::backlog::LoopSpec::goal),
                "next": "make this one change, one pull request, then call `loop_cycle` with `action` `end`",
            });
            if lost.branches {
                store.append_event(
                    env.actor,
                    Some(task.id),
                    start.session,
                    EVENT_LOOP_REPOSITORY_LOST,
                    &json!({ "item": cycle.item_id, "n": cycle.n }),
                )?;
                reply["warning"] = Value::from(REPOSITORY_LOST);
            }
            Ok(reply)
        }
        StartOutcome::Refused(StartRefusal::OpenPr(url)) if gone.contains(&url) => {
            let held = store.hold_loop_on_lost_prs(task.id, &gone, env.actor)?;
            bail!(
                "loop cycle refused: {url} is recorded as open, but the git host cannot resolve it. {}",
                lost_text(held)
            );
        }
        StartOutcome::Refused(refusal) => bail!("loop cycle refused: {refusal}"),
        StartOutcome::Stopped { item, stop, block } => {
            let block = block_text(item, block);
            bail!(
                "loop cycle refused: {stop}. {block} {}",
                ask_text(item, &stop)
            );
        }
    }
}

/// Ends the open cycle of the loop `task` runs; for a `merged` one the git host says where its pull request is and how its URL
/// is spelled.
///
/// # Errors
///
/// Fails with the refusal's reason, or when the git host or the store fails.
pub fn end(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    end: &CycleEnd<'_>,
) -> Result<Value> {
    let seen = match end.pr {
        Some(url) if end.outcome == CycleOutcome::Merged => git.pr_by_url(url)?,
        _ => None,
    };
    let cycle = store.end_loop_cycle(
        &CycleEnd {
            pr: seen.as_ref().map(|pr| pr.url.as_str()).or(end.pr),
            pr_state: seen.as_ref().map(|pr| pr.state),
            ..*end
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
/// item that may still be open. Returns what it cannot resolve, whose rows stay as they were.
fn refresh_prs(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, task: &Task) -> Result<Lost> {
    let mut lost = Lost::default();
    let mut tasks = vec![task.id];
    tasks.extend(store.loop_tasks_with_prs(task.id)?);
    for id in tasks {
        let one = store.task(id)?;
        let seen = super::prs::lookup_past_lost(store, env, git, &one)
            .map_err(|error| error.context(format!("the pull requests of `{}`", one.name)))?;
        lost.prs.extend(seen.prs);
        lost.branches |= seen.branches;
    }
    Ok(lost)
}

/// The ask to give a loop's session whose `done` failed because the git host cannot resolve a recorded pull request of the
/// task; `None` when none is lost. A released loop starts no cycle that would give it.
///
/// # Errors
///
/// Fails when the store fails or the git host cannot answer for another reason.
pub fn lost_at_close(
    store: &mut Store,
    env: &Env<'_>,
    git: &dyn GitHost,
    task: &Task,
) -> Result<Option<String>> {
    let lost = super::prs::lookup_past_lost(store, env, git, task)?;
    let urls: Vec<String> = lost.prs.into_iter().map(|pr| pr.url).collect();
    if urls.is_empty() {
        return Ok(None);
    }
    let held = store.hold_loop_on_lost_prs(task.id, &urls, env.actor)?;
    Ok(Some(lost_text(held)))
}

fn lost_text(held: LostHold) -> String {
    format!(
        "{} {}",
        block_text(held.item, held.block),
        ask_for(LOST_PR_HEADER, &held.question, &LOST_PR_OPTIONS)
    )
}

fn block_text(item: i64, block: StopBlock) -> String {
    match block {
        StopBlock::Blocked => format!("#{item} is blocked: the user decides."),
        StopBlock::Other(reason) => {
            format!("#{item} was already blocked ({reason}), so only the ask tells the user.")
        }
        StopBlock::Refused(why) => {
            format!("#{item} could not be blocked ({why}), so only the ask tells the user.")
        }
    }
}

fn ask_text(item: i64, stop: &LoopStop) -> String {
    format!(
        "{} Only the user's answer clears the stop.",
        ask_for(LOOP_HEADER, &stop.question(item), &LOOP_OPTIONS)
    )
}

fn ask_for(header: &str, question: &str, options: &[&str]) -> String {
    let options: Vec<String> = options.iter().map(|option| format!("`{option}`")).collect();
    format!(
        "Ask once with `AskUserQuestion` (a `PushNotification` just before), header `{header}`, this question word for word: \
         \"{question}\", options {}.",
        options.join(", ")
    )
}

/// Acts on the user's answers to the asks headed `Loop`, `Loop goal` and `Loop PR`, and returns what to tell the loop's
/// session; `None` for a task with no loop or an ask with none of these headers.
///
/// `Go on` clears the stop and its block, `Release the loop` releases the standing session, `Change the goal` leaves the loop
/// stopped until an ask headed `Loop goal` is answered, whose answer becomes the goal. A release counts even when the stop was
/// cleared meanwhile. The user's own words change nothing, and so does an ask with another question or other options than
/// the refusal gave.
///
/// Each answer is one transaction. One that fails is told and logged (`loop-answer`), and leaves the others standing.
///
/// # Errors
///
/// Fails when the log cannot be written.
pub fn record_answers(
    store: &mut Store,
    session: &str,
    task: &Task,
    answered: &[Answered],
) -> Result<Option<String>> {
    if task.loop_spec.is_none() {
        return Ok(None);
    }
    let mut told = Vec::new();
    for header in [LOST_PR_HEADER, LOOP_HEADER, LOOP_GOAL_HEADER] {
        for one in answered {
            if !one.header.trim().eq_ignore_ascii_case(header) {
                continue;
            }
            let done = match header {
                LOST_PR_HEADER => answer_lost_prs(store, task, one),
                LOOP_HEADER => answer_stop(store, task, one),
                _ => take_goal(store, task, &one.answer),
            };
            told.push(match done {
                Ok(text) => text,
                Err(error) => {
                    store.append_event(
                        Actor::Hook,
                        Some(task.id),
                        Some(session),
                        "note",
                        &json!({ "loop-answer": format!("{error:#}"), "header": header }),
                    )?;
                    format!(
                        "the answer to the ask headed `{header}` could not be applied ({error:#}): call `loop_cycle` `start` (or \
                         `done` after a release) to see where the loop stands, and ask again if it says so."
                    )
                }
            });
        }
    }
    Ok((!told.is_empty()).then(|| format!("headwork: {}", told.join(" "))))
}

fn answer_stop(store: &mut Store, task: &Task, given: &Answered) -> Result<String> {
    let question = given.question.trim();
    let standing = store.standing_loop_stop(task.id)?;
    let ask_again = standing.as_ref().map_or_else(String::new, |now| {
        format!(" {}", ask_text(now.item, &now.stop))
    });
    let as_given =
        store.asks_a_loop_stop(task.id, question)? && offers(&given.options, &LOOP_OPTIONS);
    if !as_given {
        return Ok(format!(
            "the answer changed nothing, since the question or its options are not those of a stop of this loop.{ask_again}"
        ));
    }
    let answer = LoopAnswer::of(&given.answer);
    if answer == Some(LoopAnswer::Release) {
        super::standing::release(store, Actor::User, task.id, ReleaseVia::Ask)?;
        return Ok(RELEASED.to_owned());
    }
    let gone = format!("that stop was cleared already, so the answer changed nothing.{ask_again}");
    let Some(now) = standing.filter(|now| now.stop.question(now.item) == question) else {
        return Ok(gone);
    };
    Ok(match answer {
        Some(LoopAnswer::GoOn) => {
            let done = store.continue_loop(now.item, Actor::User)?;
            if !done.cleared {
                return Ok(gone);
            }
            went_on(
                now.item,
                done,
                "the user lets the loop go on: the stop is cleared.",
            )
        }
        Some(LoopAnswer::ChangeGoal) => {
            if !store.want_loop_goal(task.id, Actor::User)? {
                return Ok(gone);
            }
            format!(
                "the loop stays stopped until it has another goal. Ask with `AskUserQuestion`, header `{LOOP_GOAL_HEADER}`, \
                 with at least two concrete goals as options; the user's pick or own words become the goal."
            )
        }
        Some(LoopAnswer::Release) | None => format!(
            "the user answered in their own words, which leave the loop stopped. Do what they say; to go on, ask again.{ask_again}"
        ),
    })
}

fn answer_lost_prs(store: &mut Store, task: &Task, given: &Answered) -> Result<String> {
    let question = given.question.trim();
    if !store.asks_about_lost_prs(task.id, question)? || !offers(&given.options, &LOST_PR_OPTIONS) {
        return Ok(
            "the answer changed nothing, since the question or its options are not those headwork gave.".to_owned(),
        );
    }
    let release = picks(&given.answer, RELEASE);
    if !release && !picks(&given.answer, COUNT_CLOSED) {
        return Ok(format!(
            "the user answered in their own words, so the pull request still counts as it did. Do what they say; to go on, ask \
             again. {}",
            ask_for(LOST_PR_HEADER, question, &LOST_PR_OPTIONS)
        ));
    }
    let via = release.then_some(ReleaseVia::Ask.as_str());
    let done = store.answer_lost_prs(task.id, question, via, Actor::User)?;
    if release {
        return Ok(RELEASED.to_owned());
    }
    let what = if done.cleared {
        "the user counts it as closed."
    } else {
        "it did not count as open any more."
    };
    if !store.task(task.id)?.keep {
        return Ok(format!("{what} The loop is released: call `done` again."));
    }
    Ok(went_on(store.loop_item(task.id)?, done, what))
}

fn offers(options: &[String], wanted: &[&str]) -> bool {
    options.len() == wanted.len()
        && wanted
            .iter()
            .all(|option| options.iter().any(|given| picks(given, option)))
}

fn take_goal(store: &mut Store, task: &Task, answer: &str) -> Result<String> {
    let wanted = store
        .standing_loop_stop(task.id)?
        .filter(|now| now.goal_wanted);
    let Some(now) = wanted else {
        return Ok(format!(
            "the goal stays as it is: ask headed `{LOOP_GOAL_HEADER}` only after the user picked `{CHANGE_GOAL}`."
        ));
    };
    let Some(goal) = goal_of(answer) else {
        return Ok("the answer names no goal; the loop stays stopped.".to_owned());
    };
    if ends_loop(&goal) {
        return Ok(format!(
            "`{goal}` is no goal, so the loop stays stopped. Tell the user: to end the loop they type `release` in this tab and \
             run `headwork backlog edit {} --loop off`; to go on, ask headed `{LOOP_GOAL_HEADER}` again.",
            now.item
        ));
    }
    let done = store.continue_loop_with_goal(task.id, &goal, Actor::User)?;
    let metric = task
        .loop_spec
        .as_ref()
        .and_then(headwork_core::backlog::LoopSpec::metric)
        .map_or(
            "",
            |_| " The old goal's metric is dropped, so no plateau stops the loop now.",
        );
    if !done.cleared {
        return Ok("that stop was cleared already, so the goal stays as it is.".to_owned());
    }
    let what = format!("the loop's goal is now: {goal}. The stop is cleared.{metric}");
    Ok(went_on(now.item, done, &what))
}

/// What a session is told after its loop may go on, the item's block as it really is.
fn went_on(item: i64, done: Continued, what: &str) -> String {
    let item = match (done.blocked, done.unblocked) {
        (Some(reason), _) => format!("#{item} stays blocked for another reason ({reason})."),
        (None, true) => format!("#{item} is unblocked."),
        (None, false) => format!("#{item} was not blocked."),
    };
    format!("{what} {item} Start the next cycle with `loop_cycle` `start`.")
}

/// Takes the user's unblock of item `item` as the answer to what its loop's own block asks.
///
/// A stopped loop goes on, and pull requests the git host cannot resolve count as closed; the user is a plain terminal, the
/// console or the desk.
///
/// Returns whether it did either, the item then being unblocked. Another block, or another actor, is left to the plain
/// unblock.
///
/// # Errors
///
/// Fails when the store fails; the item and the loop are then as before.
pub fn unblocked_by_user(store: &mut Store, env: &Env<'_>, item: i64) -> Result<bool> {
    if !super::standing::may_release(env.actor) {
        return Ok(false);
    }
    Ok(store.answer_loop_by_unblock(item, env.actor)?)
}
