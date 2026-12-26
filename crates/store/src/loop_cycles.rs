//! The cycles of an improvement loop (`loop_cycles`): each start and end, decided by [`headwork_core::loop_cycle`] on facts
//! read in the same transaction that writes the row, its `loop-cycle` event and its ticket output.
//!
//! The cycles are numbered and counted per item, not per task, so a loop whose session was lost and started again keeps
//! its streaks and its day's cap. A stop is written on the cycle it follows in the transaction that blocks the item, and the
//! user's answer to it in the transaction that unblocks it, so the two never disagree.

use headwork_core::backlog::{BacklogActor, BlockReason, LoopSpec, OutputKind, Target};
use headwork_core::config::LoopConfig;
use headwork_core::loop_cycle::{
    CycleEnding, CycleOutcome, EndFacts, EndPr, LoopStop, PastCycle, StartFacts, StartRefusal,
    check_end, check_start, cycle_line, cycle_title, lost_pr_note, open_pr_of, same_pr,
};
use headwork_core::{Actor, PullState, TaskState};
use rusqlite::{Connection, Row, Transaction, params};
use serde::Serialize;

use crate::backlog::{BacklogMove, check, load, write_move};
use crate::outputs::{NewOutput, Replaces, add_output_with, task_items_in};
use crate::queries::{clear_keep_in, insert_event, load_task, machine_mode};
use crate::{NOW, Store, StoreError, Task, TaskId};

/// The event of a cycle that started or ended (`step`, `item`, `n`, and what the step recorded).
pub const EVENT_LOOP_CYCLE: &str = "loop-cycle";
/// The event of a cycle whose start was refused (`item`, `why`).
pub const EVENT_LOOP_CYCLE_REFUSED: &str = "loop-cycle-refused";
/// The event of the user letting a stopped loop go on (`item`, `n`, and `goal` when it is a new one).
pub const EVENT_LOOP_CONTINUED: &str = "loop-continued";
/// The event of the user picking another goal for a stopped loop, before they gave it (`item`, `n`).
pub const EVENT_LOOP_GOAL_WANTED: &str = "loop-goal-wanted";
/// The event of the user counting a pull request the git host cannot resolve as closed (`item`, `url`).
pub const EVENT_LOOP_PR_CLOSED: &str = "loop-pr-closed";

/// One stored cycle.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoopCycle {
    /// The task whose session started it.
    pub task_id: i64,
    /// The item of the loop.
    pub item_id: i64,
    /// Its number, 1 for the item's first.
    pub n: u32,
    /// When it started.
    pub started_at: String,
    /// When it ended, none while it runs.
    pub ended_at: Option<String>,
    /// The change it picked.
    pub pick: String,
    /// Why that one.
    pub why: String,
    /// The alternatives it skipped.
    pub skipped: Option<String>,
    /// How it ended.
    pub outcome: Option<CycleOutcome>,
    /// Its pull request.
    pub pr_url: Option<String>,
    /// The metric at its end.
    pub metric_value: Option<f64>,
    /// Why the loop stopped after it, in a few words.
    pub stop_reason: Option<String>,
    /// The note of the block that stop put on the item.
    pub stop_note: Option<String>,
    /// When the user asked for another goal at that stop.
    pub goal_wanted_at: Option<String>,
    /// When the user let the loop go on after it.
    pub continued_at: Option<String>,
    /// The goal the user gave with that.
    pub new_goal: Option<String>,
}

impl LoopCycle {
    fn past(&self) -> PastCycle {
        PastCycle {
            n: self.n,
            pick: self.pick.clone(),
            outcome: self.outcome,
            metric: self.metric_value,
            stopped: self.stop(),
            continued: self.continued_at.is_some(),
            new_goal: self.new_goal.is_some(),
        }
    }

    /// The stop recorded after it, answered or not.
    fn stop(&self) -> Option<LoopStop> {
        Some(LoopStop {
            n: self.n,
            reason: self.stop_reason.clone()?,
            note: self.stop_note.clone()?,
        })
    }
}

/// A cycle about to start.
#[derive(Debug, Clone, Copy)]
pub struct CycleStart<'a> {
    /// The loop's task.
    pub task: TaskId,
    /// The session that starts it.
    pub session: Option<&'a str>,
    /// The change it picks.
    pub pick: &'a str,
    /// Why that one.
    pub why: &'a str,
    /// The alternatives it skips.
    pub skipped: Option<&'a str>,
}

/// How the open cycle ends.
#[derive(Debug, Clone, Copy)]
pub struct CycleEnd<'a> {
    /// The loop's task.
    pub task: TaskId,
    /// The session that ends it.
    pub session: Option<&'a str>,
    /// The outcome.
    pub outcome: CycleOutcome,
    /// Its pull request, as the git host spells it.
    pub pr: Option<&'a str>,
    /// Where the git host says that pull request is.
    pub pr_state: Option<PullState>,
    /// The metric now.
    pub metric: Option<f64>,
}

/// What a start came to.
#[derive(Debug, Clone, PartialEq)]
pub enum StartOutcome {
    /// The cycle started.
    Started(Box<LoopCycle>),
    /// It may not start now.
    Refused(StartRefusal),
    /// The loop stands still until the user answers.
    Stopped {
        /// The item of the loop.
        item: i64,
        /// The stop.
        stop: LoopStop,
        /// What became of the item's block.
        block: StopBlock,
    },
}

/// Whether the item of a stopped loop is blocked by the stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopBlock {
    /// It is, as `decision` with the stop's note.
    Blocked,
    /// Something else blocks it already, which stays.
    Other(BlockReason),
    /// The status guard refused the block.
    Refused(String),
}

/// A stop the user did not answer yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandingStop {
    /// The item of the loop.
    pub item: i64,
    /// The stop.
    pub stop: LoopStop,
    /// Whether the user asked for another goal at it.
    pub goal_wanted: bool,
}

/// What letting a loop go on did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Continued {
    /// Whether a stop, or a pull request counted as open, held the loop, which it cleared.
    pub cleared: bool,
    /// Whether it unblocked the item, which only takes the loop's own block off.
    pub unblocked: bool,
}

/// A loop as one transaction reads it.
struct LoadedLoop {
    task: Task,
    spec: LoopSpec,
    item: i64,
    cycles: Vec<LoopCycle>,
}

impl LoadedLoop {
    fn past(&self) -> Vec<PastCycle> {
        self.cycles.iter().map(LoopCycle::past).collect()
    }
}

fn load_loop(conn: &Connection, id: TaskId) -> Result<LoadedLoop, StoreError> {
    let task = load_task(conn, id)?;
    let spec = task
        .loop_spec
        .clone()
        .ok_or_else(|| StoreError::NotALoop(task.name.to_string()))?;
    let item = task_items_in(conn, id.0)?
        .single()
        .ok_or_else(|| StoreError::NotALoop(task.name.to_string()))?;
    let cycles = cycles_of(conn, item)?;
    Ok(LoadedLoop {
        task,
        spec,
        item,
        cycles,
    })
}

/// The last cycle and its stop, when the user did not answer that yet.
fn standing(cycles: &[LoopCycle]) -> Option<(&LoopCycle, LoopStop)> {
    let last = cycles.last().filter(|last| last.continued_at.is_none())?;
    last.stop().map(|stop| (last, stop))
}

/// Whether the block of item `item` is the one its loop put there with this `note`.
fn blocked_by(conn: &Connection, item: i64, note: &str) -> Result<bool, StoreError> {
    Ok(load(conn, item)?.draft.status.block().is_some_and(|block| {
        block.reason == BlockReason::Decision && block.note.as_deref() == Some(note)
    }))
}

fn block_item(
    tx: &Transaction<'_>,
    task: TaskId,
    item: i64,
    note: &str,
    actor: Actor,
) -> Result<StopBlock, StoreError> {
    let before = load(tx, item)?;
    if let Some(block) = before.draft.status.block() {
        let own = block.reason == BlockReason::Decision && block.note.as_deref() == Some(note);
        return Ok(if own {
            StopBlock::Blocked
        } else {
            StopBlock::Other(block.reason)
        });
    }
    let target = Target::Blocked {
        reason: BlockReason::Decision,
        note: Some(note.to_owned()),
    };
    let request = BacklogMove {
        actor_task: Some(task),
        ..BacklogMove::new(target, BacklogActor::from_actor(actor, false), actor, true)
    };
    match check(tx, &before, &request) {
        Ok(allowed) => {
            write_move(tx, &before, &allowed, &request)?;
            Ok(StopBlock::Blocked)
        }
        Err(StoreError::BacklogRefused { reason, .. }) => Ok(StopBlock::Refused(reason)),
        Err(error) => Err(error),
    }
}

/// Takes the loop's own block with this `note` off item `item`; another block stays. Returns whether it did.
fn unblock_item(
    tx: &Transaction<'_>,
    task: Option<TaskId>,
    item: i64,
    note: &str,
    actor: Actor,
) -> Result<bool, StoreError> {
    if !blocked_by(tx, item, note)? {
        return Ok(false);
    }
    let before = load(tx, item)?;
    let request = BacklogMove {
        actor_task: task.filter(|_| actor == Actor::Worker),
        ..BacklogMove::new(
            Target::Unblock,
            BacklogActor::from_actor(actor, false),
            actor,
            true,
        )
    };
    let step = check(tx, &before, &request)?;
    write_move(tx, &before, &step, &request)?;
    Ok(true)
}

fn read(row: &Row<'_>) -> rusqlite::Result<(LoopCycle, Option<String>)> {
    Ok((
        LoopCycle {
            task_id: row.get(0)?,
            item_id: row.get(1)?,
            n: row.get(2)?,
            started_at: row.get(3)?,
            ended_at: row.get(4)?,
            pick: row.get(5)?,
            why: row.get(6)?,
            skipped: row.get(7)?,
            outcome: None,
            pr_url: row.get(9)?,
            metric_value: row.get(10)?,
            stop_reason: row.get(11)?,
            stop_note: row.get(12)?,
            goal_wanted_at: row.get(13)?,
            continued_at: row.get(14)?,
            new_goal: row.get(15)?,
        },
        row.get(8)?,
    ))
}

fn cycles_of(conn: &Connection, item: i64) -> Result<Vec<LoopCycle>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT task_id, item_id, n, started_at, ended_at, pick, why, skipped, outcome, pr_url, metric_value,
                stop_reason, stop_note, goal_wanted_at, continued_at, new_goal
         FROM loop_cycles WHERE item_id = ?1 ORDER BY n",
    )?;
    let rows = statement.query_map(params![item], read)?;
    rows.map(|row| {
        let (cycle, outcome) = row?;
        Ok(LoopCycle {
            outcome: outcome.map(|word| word.parse()).transpose()?,
            ..cycle
        })
    })
    .collect()
}

/// The tasks whose pull requests are the loop's: its own, those that worked on its item, and their parts.
const LOOP_TASKS: &str =
    "WITH own(id) AS (SELECT ?1 UNION SELECT task_id FROM item_tasks WHERE item_id = ?2)
     SELECT id FROM own UNION SELECT id FROM tasks WHERE parent_id IN (SELECT id FROM own)";

/// Every pull request recorded for the loop, oldest first, as URL and state; `task` is absent for an item no task works on.
fn loop_prs(
    conn: &Connection,
    task: Option<TaskId>,
    item: i64,
) -> Result<Vec<(String, PullState)>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT url, state FROM prs WHERE task_id IN ({LOOP_TASKS}) ORDER BY id"
    ))?;
    let rows = statement.query_map(params![task.map(|task| task.0), item], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (url, state) = row?;
        Ok((url, state.parse()?))
    })
    .collect()
}

/// The pull request the git host could not resolve whose block item `item` has.
fn lost_pr_block(
    conn: &Connection,
    task: Option<TaskId>,
    item: i64,
) -> Result<Option<String>, StoreError> {
    for (url, _) in loop_prs(conn, task, item)? {
        if blocked_by(conn, item, &lost_pr_note(&url))? {
            return Ok(Some(url));
        }
    }
    Ok(None)
}

fn decide(
    conn: &Connection,
    loaded: &LoadedLoop,
    limits: LoopConfig,
) -> Result<Result<u32, StartRefusal>, StoreError> {
    let last_day: u32 = conn.query_row(
        "SELECT count(*) FROM loop_cycles
         WHERE item_id = ?1 AND started_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day')",
        params![loaded.item],
        |row| row.get(0),
    )?;
    let recorded = loop_prs(conn, Some(loaded.task.id), loaded.item)?;
    Ok(check_start(
        &StartFacts {
            released: !loaded.task.keep,
            machine: machine_mode(conn)?,
            dispatch_running: crate::dispatch::dispatch_in(conn)?.is_running(),
            max_cycles: loaded.spec.max_cycles(),
            measured: loaded.spec.metric().is_some(),
            last_day,
            open_pr: open_pr_of(&recorded),
            cycles: &loaded.past(),
        },
        limits,
    ))
}

fn store_output(
    conn: &Connection,
    task: &Task,
    cycle: &LoopCycle,
    actor: Actor,
) -> Result<(), StoreError> {
    let ending = cycle.outcome.map(|outcome| CycleEnding {
        outcome,
        pr: cycle.pr_url.as_deref(),
        metric: cycle.metric_value,
    });
    add_output_with(
        conn,
        &NewOutput {
            item_id: cycle.item_id,
            task_id: Some(task.id.0),
            kind: OutputKind::Decision,
            title: &cycle_title(cycle.n, &cycle.pick),
            body: &cycle_line(
                cycle.n,
                &cycle.pick,
                &cycle.why,
                cycle.skipped.as_deref(),
                ending,
            ),
            url: cycle.pr_url.as_deref(),
            path: None,
            meta: Some(&serde_json::json!({ "loop_cycle": cycle.n, "outcome": cycle.outcome })),
            created_by: &task.name.to_string(),
        },
        Replaces::SameTitle,
        actor,
    )?;
    Ok(())
}

impl Store {
    /// Every cycle of item `item`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn loop_cycles(&self, item: i64) -> Result<Vec<LoopCycle>, StoreError> {
        cycles_of(&self.conn, item)
    }

    /// The item of the loop `task` runs.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`] for a task with no loop or no single item, or a read error.
    pub fn loop_item(&self, task: TaskId) -> Result<i64, StoreError> {
        load_loop(&self.conn, task).map(|loaded| loaded.item)
    }

    /// The other tasks of the loop `task` runs whose recorded pull request is open or whose session may still open one:
    /// what to ask the git host about before a start.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn loop_tasks_with_prs(&self, task: TaskId) -> Result<Vec<TaskId>, StoreError> {
        let item = self.loop_item(task)?;
        let mut statement = self.conn.prepare(&format!(
            "SELECT id FROM tasks t WHERE id != ?1 AND id IN ({LOOP_TASKS})
               AND (state NOT IN (?3, ?4) OR EXISTS (SELECT 1 FROM prs WHERE task_id = t.id AND state = 'open'))
             ORDER BY id"
        ))?;
        let rows = statement.query_map(
            params![
                task.0,
                item,
                TaskState::Closed.as_str(),
                TaskState::Dropped.as_str()
            ],
            |row| row.get(0).map(TaskId),
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Why the loop of `task` may not start its next cycle by what the store holds now, without writing anything; the pull
    /// requests are as last recorded.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn loop_start_refusal(
        &self,
        task: TaskId,
        limits: LoopConfig,
    ) -> Result<Option<StartRefusal>, StoreError> {
        let loaded = load_loop(&self.conn, task)?;
        Ok(decide(&self.conn, &loaded, limits)?.err())
    }

    /// The recorded stop of the loop of `task` that the user did not answer yet.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn standing_loop_stop(&self, task: TaskId) -> Result<Option<StandingStop>, StoreError> {
        let loaded = load_loop(&self.conn, task)?;
        Ok(standing(&loaded.cycles).map(|(last, stop)| StandingStop {
            item: loaded.item,
            stop,
            goal_wanted: last.goal_wanted_at.is_some(),
        }))
    }

    /// Whether `question` is the ask of a stop of the loop of `task`, answered or not.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn asks_a_loop_stop(&self, task: TaskId, question: &str) -> Result<bool, StoreError> {
        let loaded = load_loop(&self.conn, task)?;
        Ok(loaded
            .cycles
            .iter()
            .filter_map(LoopCycle::stop)
            .any(|stop| stop.question(loaded.item) == question))
    }

    /// Whether item `item` is blocked by the standing stop of its loop, and by nothing else.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] or a read error.
    pub fn loop_stop_blocks(&self, item: i64) -> Result<bool, StoreError> {
        let cycles = cycles_of(&self.conn, item)?;
        standing(&cycles).map_or(Ok(false), |(_, stop)| {
            blocked_by(&self.conn, item, &stop.note)
        })
    }

    /// Starts the loop's next cycle when [`check_start`] lets it: the row, an [`EVENT_LOOP_CYCLE`] and the ticket output
    /// in one transaction. A refusal logs [`EVENT_LOOP_CYCLE_REFUSED`]; one that stops the loop also records the stop on
    /// the last cycle and blocks the item as `decision`, unless something else blocks it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn start_loop_cycle(
        &mut self,
        start: &CycleStart<'_>,
        limits: LoopConfig,
        actor: Actor,
    ) -> Result<StartOutcome, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, start.task)?;
        let item = loaded.item;
        let n = match decide(&tx, &loaded, limits)? {
            Ok(n) => n,
            Err(refusal) => {
                insert_event(
                    &tx,
                    actor,
                    Some(start.task),
                    start.session,
                    EVENT_LOOP_CYCLE_REFUSED,
                    &serde_json::json!({ "item": item, "why": refusal.to_string() }),
                )?;
                let outcome = if let StartRefusal::Stopped(stop) = refusal {
                    tx.execute(
                        "UPDATE loop_cycles SET stop_reason = ?3, stop_note = ?4 WHERE item_id = ?1 AND n = ?2",
                        params![item, stop.n, stop.reason, stop.note],
                    )?;
                    let block = block_item(&tx, start.task, item, &stop.note, actor)?;
                    StartOutcome::Stopped { item, stop, block }
                } else {
                    StartOutcome::Refused(refusal)
                };
                tx.commit()?;
                return Ok(outcome);
            }
        };
        let started_at: String = tx.query_row(
            &format!(
                "INSERT INTO loop_cycles (task_id, item_id, n, started_at, pick, why, skipped)
                 VALUES (?1, ?2, ?3, {NOW}, ?4, ?5, ?6) RETURNING started_at"
            ),
            params![start.task.0, item, n, start.pick, start.why, start.skipped],
            |row| row.get(0),
        )?;
        let cycle = LoopCycle {
            task_id: start.task.0,
            item_id: item,
            n,
            started_at,
            ended_at: None,
            pick: start.pick.to_owned(),
            why: start.why.to_owned(),
            skipped: start.skipped.map(str::to_owned),
            outcome: None,
            pr_url: None,
            metric_value: None,
            stop_reason: None,
            stop_note: None,
            goal_wanted_at: None,
            continued_at: None,
            new_goal: None,
        };
        insert_event(
            &tx,
            actor,
            Some(start.task),
            start.session,
            EVENT_LOOP_CYCLE,
            &serde_json::json!({
                "step": "start", "item": item, "n": n, "pick": cycle.pick, "why": cycle.why, "skipped": cycle.skipped,
            }),
        )?;
        store_output(&tx, &loaded.task, &cycle, actor)?;
        if let Some(url) = lost_pr_block(&tx, Some(start.task), item)? {
            unblock_item(&tx, Some(start.task), item, &lost_pr_note(&url), actor)?;
        }
        tx.commit()?;
        Ok(StartOutcome::Started(Box::new(cycle)))
    }

    /// Ends the loop's open cycle when [`check_end`] lets it: the row, an [`EVENT_LOOP_CYCLE`] and the ticket output, which
    /// replaces the start's, in one transaction. A released or paused loop ends its cycle too.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::LoopEnd`] with the refusal, [`StoreError::NotALoop`], or a read or write error.
    pub fn end_loop_cycle(
        &mut self,
        end: &CycleEnd<'_>,
        actor: Actor,
    ) -> Result<LoopCycle, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, end.task)?;
        let item = loaded.item;
        let open = loaded.cycles.iter().find(|cycle| cycle.outcome.is_none());
        let recorded = loop_prs(&tx, Some(end.task), item)?;
        let pr = end.pr.map(|url| EndPr {
            url,
            state: end.pr_state,
            of_loop: recorded.iter().any(|(known, _)| same_pr(known, url)),
            used_by: loaded
                .cycles
                .iter()
                .filter(|cycle| cycle.outcome == Some(CycleOutcome::Merged))
                .find(|cycle| {
                    cycle
                        .pr_url
                        .as_deref()
                        .is_some_and(|used| same_pr(used, url))
                })
                .map(|cycle| cycle.n),
        });
        check_end(&EndFacts {
            open: open.is_some(),
            outcome: end.outcome,
            pr,
            metric: end.metric,
            measured_by: loaded.spec.metric(),
        })?;
        let open = open.ok_or(headwork_core::loop_cycle::EndRefusal::NoneOpen)?;
        let ended_at: String = tx.query_row(
            &format!(
                "UPDATE loop_cycles SET ended_at = {NOW}, outcome = ?3, pr_url = ?4, metric_value = ?5
                 WHERE item_id = ?1 AND n = ?2 RETURNING ended_at"
            ),
            params![item, open.n, end.outcome.as_str(), end.pr, end.metric],
            |row| row.get(0),
        )?;
        let cycle = LoopCycle {
            ended_at: Some(ended_at),
            outcome: Some(end.outcome),
            pr_url: end.pr.map(str::to_owned),
            metric_value: end.metric,
            ..open.clone()
        };
        insert_event(
            &tx,
            actor,
            Some(end.task),
            end.session,
            EVENT_LOOP_CYCLE,
            &serde_json::json!({
                "step": "end", "item": item, "n": cycle.n, "pick": cycle.pick, "outcome": end.outcome, "pr": end.pr,
                "metric": end.metric,
            }),
        )?;
        store_output(&tx, &loaded.task, &cycle, actor)?;
        tx.commit()?;
        Ok(cycle)
    }

    /// The pull requests recorded for the loop of `task`, oldest first, as URL and state.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn loop_prs(&self, task: TaskId) -> Result<Vec<(String, PullState)>, StoreError> {
        let item = self.loop_item(task)?;
        loop_prs(&self.conn, Some(task), item)
    }

    /// Blocks the item of the loop of `task` as `decision` because the git host cannot resolve its open pull request at
    /// `url`, unless something else blocks it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn block_loop_on_lost_pr(
        &mut self,
        task: TaskId,
        url: &str,
        actor: Actor,
    ) -> Result<StopBlock, StoreError> {
        let tx = self.conn.transaction()?;
        let item = load_loop(&tx, task)?.item;
        let block = block_item(&tx, task, item, &lost_pr_note(url), actor)?;
        tx.commit()?;
        Ok(block)
    }

    /// The pull request the git host could not resolve that blocks item `item` for its loop.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] or a read error.
    pub fn lost_pr_blocking(&self, item: i64) -> Result<Option<String>, StoreError> {
        let task = load(&self.conn, item)?.task.map(|task| TaskId(task.id));
        lost_pr_block(&self.conn, task, item)
    }

    /// Counts the pull request at `url` as closed on every open row of the loop of item `item` that names it, takes its block
    /// off the item, and logs [`EVENT_LOOP_PR_CLOSED`], in one transaction. Who may call it is the caller's check: only the
    /// user knows whether it is really over. A later look at the git host that finds it again records it again.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`], or a read or write error.
    pub fn count_loop_pr_closed(
        &mut self,
        item: i64,
        url: &str,
        actor: Actor,
    ) -> Result<Continued, StoreError> {
        let tx = self.conn.transaction()?;
        let task = load(&tx, item)?.task.map(|task| TaskId(task.id));
        let open: Vec<String> = loop_prs(&tx, task, item)?
            .into_iter()
            .filter(|(known, state)| *state == PullState::Open && same_pr(known, url))
            .map(|(known, _)| known)
            .collect();
        for known in &open {
            tx.execute(
                &format!(
                    "UPDATE prs SET state = 'closed', checked_at = {NOW}
                     WHERE url = ?3 AND state = 'open' AND task_id IN ({LOOP_TASKS})"
                ),
                params![task.map(|task| task.0), item, known],
            )?;
        }
        if !open.is_empty() {
            insert_event(
                &tx,
                actor,
                task,
                None,
                EVENT_LOOP_PR_CLOSED,
                &serde_json::json!({ "item": item, "url": url }),
            )?;
        }
        let done = Continued {
            cleared: !open.is_empty(),
            unblocked: unblock_item(&tx, task, item, &lost_pr_note(url), actor)?,
        };
        tx.commit()?;
        Ok(done)
    }

    /// Notes on the standing stop of the loop of `task` that the user wants another goal, which the next answer may then
    /// give, and logs [`EVENT_LOOP_GOAL_WANTED`]. Returns whether a stop stood.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn want_loop_goal(&mut self, task: TaskId, actor: Actor) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, task)?;
        let Some((last, _)) = standing(&loaded.cycles) else {
            return Ok(false);
        };
        tx.execute(
            &format!("UPDATE loop_cycles SET goal_wanted_at = {NOW} WHERE item_id = ?1 AND n = ?2"),
            params![loaded.item, last.n],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_LOOP_GOAL_WANTED,
            &serde_json::json!({ "item": loaded.item, "n": last.n }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Lets the stopped loop of item `item` go on after its last cycle, unblocks the item when the stop blocked it, and logs
    /// [`EVENT_LOOP_CONTINUED`], in one transaction. Who may call it is the caller's check: only the user clears a stop.
    /// Nothing is written when none stands.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`], or a read or write error; the stop then stands as before.
    pub fn continue_loop(&mut self, item: i64, actor: Actor) -> Result<Continued, StoreError> {
        let tx = self.conn.transaction()?;
        let task = load(&tx, item)?.task.map(|task| TaskId(task.id));
        let done = go_on(&tx, item, task, None, actor)?;
        tx.commit()?;
        Ok(done)
    }

    /// As [`Store::continue_loop`] for the loop of `task`, towards the `goal` the user gave: the task and its item take
    /// [`LoopSpec::with_goal`], so the old goal's metric goes with it.
    ///
    /// # Errors
    ///
    /// As [`Store::continue_loop`], [`StoreError::NotALoop`], or [`StoreError::BadLoopSpec`] for a blank goal.
    pub fn continue_loop_with_goal(
        &mut self,
        task: TaskId,
        goal: &str,
        actor: Actor,
    ) -> Result<Continued, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, task)?;
        let spec = loaded.spec.with_goal(goal)?;
        let done = go_on(&tx, loaded.item, Some(task), Some(spec.goal()), actor)?;
        if done.cleared {
            for (sql, id) in [
                (
                    "UPDATE tasks SET loop_goal = ?2, loop_metric = ?3 WHERE id = ?1",
                    task.0,
                ),
                (
                    "UPDATE backlog_items SET loop_goal = ?2, loop_metric = ?3 WHERE id = ?1 AND loop_goal IS NOT NULL",
                    loaded.item,
                ),
            ] {
                tx.execute(sql, params![id, spec.goal(), spec.metric()])?;
            }
        }
        tx.commit()?;
        Ok(done)
    }

    /// Releases the standing session `task` of a loop as [`Store::clear_task_keep`] does and takes the loop's own block off
    /// the item, in one transaction. Returns whether `keep` was set.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn release_loop(
        &mut self,
        task: TaskId,
        via: &str,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, task)?;
        let was_set = clear_keep_in(&tx, task, via, actor)?;
        if let Some((_, stop)) = standing(&loaded.cycles) {
            unblock_item(&tx, Some(task), loaded.item, &stop.note, actor)?;
        }
        if let Some(url) = lost_pr_block(&tx, Some(task), loaded.item)? {
            unblock_item(&tx, Some(task), loaded.item, &lost_pr_note(&url), actor)?;
        }
        tx.commit()?;
        Ok(was_set)
    }
}

fn go_on(
    tx: &Transaction<'_>,
    item: i64,
    task: Option<TaskId>,
    goal: Option<&str>,
    actor: Actor,
) -> Result<Continued, StoreError> {
    let cycles = cycles_of(tx, item)?;
    let Some((last, stop)) = standing(&cycles) else {
        return Ok(Continued::default());
    };
    tx.execute(
        &format!(
            "UPDATE loop_cycles SET continued_at = {NOW}, new_goal = ?3 WHERE item_id = ?1 AND n = ?2"
        ),
        params![item, last.n, goal],
    )?;
    insert_event(
        tx,
        actor,
        task,
        None,
        EVENT_LOOP_CONTINUED,
        &serde_json::json!({ "item": item, "n": last.n, "goal": goal }),
    )?;
    Ok(Continued {
        cleared: true,
        unblocked: unblock_item(tx, task, item, &stop.note, actor)?,
    })
}
