//! The cycles of an improvement loop (`loop_cycle`): the start and end a loop's session asks for, and the user's answer
//! that lets a stopped loop go on.
//!
//! The decisions are [`headwork_core::loop_cycle`]'s, made by the store in the transaction that writes them down. Here are
//! the steps around it. The git host is asked about the loop's pull requests only when nothing the store holds refuses the
//! start already. Only the user clears a stop: with the ask headed `Loop`, whose question and options are those the refusal
//! gave, or by taking the stop's block off the item.

use anyhow::{Result, bail};
use headwork_adapters::git::GitHost;
use headwork_core::Actor;
use headwork_core::guard::ask::plain_label;
use headwork_core::loop_cycle::{
    CHANGE_GOAL, CycleOutcome, LOOP_GOAL_HEADER, LOOP_HEADER, LOOP_OPTIONS, LoopAnswer, LoopStop,
    StartRefusal, goal_of,
};
use headwork_store::{
    Continued, CycleEnd, CycleStart, EVENT_LOOP_CYCLE_REFUSED, StartOutcome, StopBlock, Store, Task,
};
use serde_json::{Value, json};

use super::Env;

/// The worker tool of a loop's session.
pub const LOOP_TOOL: &str = "loop_cycle";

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
    let limits = env.config.loop_limits;
    let host_decides = matches!(
        store.loop_start_refusal(task.id, limits)?,
        None | Some(StartRefusal::OpenPr(_))
    );
    if host_decides && let Err(error) = refresh_prs(store, env, git, task) {
        let why =
            format!("cannot tell whether a pull request of the loop is still open: {error:#}");
        store.append_event(
            env.actor,
            Some(task.id),
            start.session,
            EVENT_LOOP_CYCLE_REFUSED,
            &json!({ "why": why }),
        )?;
        bail!("loop cycle refused: {why}");
    }
    match store.start_loop_cycle(start, limits, env.actor)? {
        StartOutcome::Started(cycle) => Ok(json!({
            "cycle": cycle.n,
            "item": cycle.item_id,
            "goal": task.loop_spec.as_ref().map(headwork_core::backlog::LoopSpec::goal),
            "next": "make this one change, one pull request, then call `loop_cycle` with `action` `end`",
        })),
        StartOutcome::Refused(refusal) => bail!("loop cycle refused: {refusal}"),
        StartOutcome::Stopped { item, stop, block } => {
            let block = match block {
                StopBlock::Blocked => format!("#{item} is blocked: the user decides."),
                StopBlock::Other(reason) => {
                    format!(
                        "#{item} was already blocked ({reason}), so only the ask tells the user."
                    )
                }
                StopBlock::Refused(why) => {
                    format!("#{item} could not be blocked ({why}), so only the ask tells the user.")
                }
            };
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
/// item that may still be open.
fn refresh_prs(store: &mut Store, env: &Env<'_>, git: &dyn GitHost, task: &Task) -> Result<()> {
    let mut tasks = vec![task.id];
    tasks.extend(store.loop_tasks_with_prs(task.id)?);
    for id in tasks {
        let one = store.task(id)?;
        super::prs::lookup(store, env, git, &one)
            .map_err(|error| error.context(format!("the pull requests of `{}`", one.name)))?;
    }
    Ok(())
}

fn ask_text(item: i64, stop: &LoopStop) -> String {
    format!(
        "Ask once with `AskUserQuestion` (a `PushNotification` just before), header `{LOOP_HEADER}`, this question word for \
         word: \"{}\", options {}. Only the user's answer clears the stop.",
        stop.question(item),
        LOOP_OPTIONS.map(|option| format!("`{option}`")).join(", ")
    )
}

/// Acts on the user's answers to the asks headed `Loop` and `Loop goal`, and returns what to tell the loop's session; `None` for
/// a task with no loop or an ask with neither header.
///
/// `Go on` clears the stop and its block, `Release the loop` releases the standing session, `Change the goal` leaves the loop
/// stopped until an ask headed `Loop goal` is answered, whose answer becomes the goal. A release counts even when the stop was
/// cleared meanwhile. The user's own words change nothing, and so does an ask with another question or other options than
/// the refusal gave.
///
/// # Errors
///
/// Fails when the store fails; the stop then stands as before.
pub fn record_answers(
    store: &mut Store,
    task: &Task,
    answered: &[Answered],
) -> Result<Option<String>> {
    if task.loop_spec.is_none() {
        return Ok(None);
    }
    let mut told = Vec::new();
    for one in answered {
        if one.header.trim().eq_ignore_ascii_case(LOOP_HEADER) {
            told.push(answer_stop(store, task, one)?);
        }
    }
    for one in answered {
        if one.header.trim().eq_ignore_ascii_case(LOOP_GOAL_HEADER) {
            told.push(take_goal(store, task, &one.answer)?);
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
    let as_given = store.asks_a_loop_stop(task.id, question)? && offers_the_options(&given.options);
    if !as_given {
        return Ok(format!(
            "the answer changed nothing, since the question or its options are not those of a stop of this loop.{ask_again}"
        ));
    }
    let answer = LoopAnswer::of(&given.answer);
    if answer == Some(LoopAnswer::Release) {
        super::standing::release_loop(store, Actor::User, task.id)?;
        return Ok(
            "the user released this loop: keep is cleared and no new cycle starts. Finish what is open, then close yourself \
             with `done`."
                .to_owned(),
        );
    }
    let Some(now) = standing.filter(|now| now.stop.question(now.item) == question) else {
        return Ok(format!(
            "that stop was cleared already, so the answer changed nothing.{ask_again}"
        ));
    };
    Ok(match answer {
        Some(LoopAnswer::GoOn) => {
            let done = store.continue_loop(now.item, Actor::User)?;
            went_on(store, now.item, done, "the user lets the loop go on.")?
        }
        Some(LoopAnswer::ChangeGoal) => {
            store.want_loop_goal(task.id, Actor::User)?;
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

fn offers_the_options(options: &[String]) -> bool {
    let plain = |label: &str| plain_label(label).to_lowercase();
    options.len() == LOOP_OPTIONS.len()
        && LOOP_OPTIONS
            .iter()
            .all(|wanted| options.iter().any(|given| plain(given) == plain(wanted)))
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
    let done = store.continue_loop_with_goal(task.id, &goal, Actor::User)?;
    let metric = task
        .loop_spec
        .as_ref()
        .and_then(headwork_core::backlog::LoopSpec::metric)
        .map_or(
            "",
            |_| " The old goal's metric is dropped, so no plateau stops the loop now.",
        );
    let what = format!("the loop's goal is now: {goal}.{metric}");
    went_on(store, now.item, done, &what)
}

/// What a session is told after its loop may go on, the item's block as it really is.
fn went_on(store: &Store, item: i64, done: Continued, what: &str) -> Result<String> {
    let block = store
        .backlog_item(item)?
        .draft
        .status
        .block()
        .map(|block| block.reason);
    let item = match (done.unblocked, block) {
        (_, Some(reason)) => format!("#{item} stays blocked for another reason ({reason})."),
        (true, None) => format!("#{item} is unblocked."),
        (false, None) => format!("#{item} was not blocked."),
    };
    Ok(format!(
        "{what} The stop is cleared; {item} Start the next cycle with `loop_cycle` `start`."
    ))
}

/// Lets a stopped loop go on when the user takes the stop's own block off item `item`, from a plain terminal, the console or
/// the desk.
///
/// Returns whether it did, the item then being unblocked. Another block, or another actor, is left to the plain unblock.
///
/// # Errors
///
/// Fails when the store fails; the item and the stop are then as before.
pub fn unblocked_by_user(store: &mut Store, env: &Env<'_>, item: i64) -> Result<bool> {
    if !super::standing::may_release(env.actor) || !store.loop_stop_blocks(item)? {
        return Ok(false);
    }
    Ok(store.continue_loop(item, env.actor)?.unblocked)
}
