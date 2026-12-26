//! The cycles of an improvement loop (`loop_cycles`): each start and end, decided by [`headwork_core::loop_cycle`] on facts
//! read in the same transaction that writes the row, its `loop-cycle` event and its ticket output.
//!
//! The cycles are numbered per item, not per task, so a loop whose session was lost and started again keeps its streaks. The
//! cycle limit, the streaks and the stops see only the current loop: the trailing run of cycles whose task has its goal and
//! metric. The day's cap, the open cycle and the pull requests see every cycle of the item. A stop is written on the cycle it
//! follows in the transaction that blocks the item, and the user's answer to it in the transaction that unblocks it, so the
//! two never disagree.

use headwork_core::backlog::{BacklogActor, BlockReason, LoopSpec, OutputKind, Target};
use headwork_core::config::LoopConfig;
use headwork_core::loop_cycle::{
    CycleEnding, CycleOutcome, EndFacts, EndPr, LoopPr, LoopStop, PastCycle, StartFacts,
    StartRefusal, check_end, check_start, cycle_line, cycle_title, lost_pr_note, lost_pr_question,
    open_pr_of, same_pr,
};
use headwork_core::quiet::LoopTurn;
use headwork_core::{Actor, PullState, TaskState};
use rusqlite::{Connection, Row, Transaction, params};
use serde::Serialize;

use crate::backlog::{BacklogMove, check, load, write_move};
use crate::outputs::{NewOutput, Replaces, add_output_with, task_items_in};
use crate::queries::{clear_keep_in, insert_event, load_task, machine_mode};
use crate::{NOW, Store, StoreError, Task, TaskId};

/// The event of a cycle that started or ended (`step`, `item`, `n`, and what the step recorded).
pub const EVENT_LOOP_CYCLE: &str = "loop-cycle";
/// The event of a cycle whose start was refused (`item`, `why`), by the store or because the git host could not be asked.
pub const EVENT_LOOP_CYCLE_REFUSED: &str = "loop-cycle-refused";
/// The event of the user letting a stopped loop go on (`item`, `n`, and `goal` when it is a new one).
pub const EVENT_LOOP_CONTINUED: &str = "loop-continued";
/// The event of the user picking another goal for a stopped loop, before they gave it (`item`, `n`).
pub const EVENT_LOOP_GOAL_WANTED: &str = "loop-goal-wanted";
/// The event of the user counting pull requests the git host cannot resolve as closed (`item`, `urls`).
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

/// What the board shows of a loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoopRow {
    /// The number of its latest cycle, 0 before the first.
    pub cycle: u32,
    /// The change that cycle picked.
    pub pick: Option<String>,
    /// The loop's open pull request.
    pub open_pr: Option<String>,
}

/// The board's row of the loop `task` runs; `None` for a task with no loop, no single item, or a released one.
pub(crate) fn row_of(conn: &Connection, task: &Task) -> Result<Option<LoopRow>, StoreError> {
    if task.loop_spec.is_none() || !task.keep {
        return Ok(None);
    }
    let loaded = match load_loop(conn, task.id) {
        Ok(loaded) => loaded,
        Err(StoreError::NotALoop(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let recorded = loop_prs(conn, Some(task.id), loaded.item)?;
    let last = loaded.cycles.last();
    Ok(Some(LoopRow {
        cycle: last.map_or(0, |cycle| cycle.n),
        pick: last.map(|cycle| cycle.pick.clone()),
        open_pr: open_pr_of(&recorded).map(str::to_owned),
    }))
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

/// What an answer that lets a loop go on did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Continued {
    /// Whether what the answer is about still held the loop, which it cleared.
    pub cleared: bool,
    /// Whether it unblocked the item, which only takes the loop's own block off.
    pub unblocked: bool,
    /// Why the item is blocked now, by something else.
    pub blocked: Option<BlockReason>,
}

/// A loop that pull requests the git host cannot resolve hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostHold {
    /// The item of the loop.
    pub item: i64,
    /// The question to put to the user.
    pub question: String,
    /// What became of the item's block.
    pub block: StopBlock,
}

/// What the loop's own block on its item stands for.
enum OwnBlock {
    /// A stop.
    Stop,
    /// Pull requests the git host cannot resolve, with the question about them.
    LostPrs(String),
    /// Pull requests the git host resolves again.
    Settled,
}

/// A loop as one transaction reads it.
struct LoadedLoop {
    task: Task,
    spec: LoopSpec,
    item: i64,
    cycles: Vec<LoopCycle>,
    earlier: u32,
}

impl LoadedLoop {
    fn current(&self) -> &[LoopCycle] {
        let from = self.cycles.partition_point(|cycle| cycle.n <= self.earlier);
        self.cycles.get(from..).unwrap_or_default()
    }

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
    let earlier = earlier_cycles(conn, item, Some(id))?;
    Ok(LoadedLoop {
        task,
        spec,
        item,
        cycles,
        earlier,
    })
}

/// The number of the last cycle of item `item` before its current loop, 0 when every cycle is of it. The current loop is the
/// trailing run of cycles whose task has the goal and metric of the loop of `task`, or of the last cycle's task when `task`
/// runs none.
fn earlier_cycles(conn: &Connection, item: i64, task: Option<TaskId>) -> Result<u32, StoreError> {
    Ok(conn.query_row(
        "WITH current_loop AS (SELECT loop_goal, loop_metric FROM tasks WHERE id = coalesce(
             (SELECT id FROM tasks WHERE id = ?2 AND loop_goal IS NOT NULL),
             (SELECT task_id FROM loop_cycles WHERE item_id = ?1 ORDER BY n DESC LIMIT 1)))
         SELECT coalesce(max(c.n), 0) FROM loop_cycles c JOIN tasks t ON t.id = c.task_id, current_loop l
         WHERE c.item_id = ?1 AND (t.loop_goal IS NOT l.loop_goal OR t.loop_metric IS NOT l.loop_metric)",
        params![item, task.map(|task| task.0)],
        |row| row.get(0),
    )?)
}

/// The cycles of the current loop of item `item` ([`earlier_cycles`]), oldest first.
fn current_cycles(
    conn: &Connection,
    item: i64,
    task: Option<TaskId>,
) -> Result<Vec<LoopCycle>, StoreError> {
    let earlier = earlier_cycles(conn, item, task)?;
    let mut cycles = cycles_of(conn, item)?;
    cycles.retain(|cycle| cycle.n > earlier);
    Ok(cycles)
}

/// The last cycle and its stop, when the user did not answer that yet.
fn standing(cycles: &[LoopCycle]) -> Option<(&LoopCycle, LoopStop)> {
    let last = cycles.last().filter(|last| last.continued_at.is_none())?;
    last.stop().map(|stop| (last, stop))
}

/// What the block of item `item` stands for when its loop put it there; `None` with no block or another one's.
fn own_block(
    conn: &Connection,
    task: Option<TaskId>,
    item: i64,
    cycles: &[LoopCycle],
) -> Result<Option<OwnBlock>, StoreError> {
    let status = load(conn, item)?.draft.status;
    let Some(note) = status
        .block()
        .filter(|block| block.reason == BlockReason::Decision)
        .and_then(|block| block.note.as_deref())
    else {
        return Ok(None);
    };
    if standing(cycles).is_some_and(|(_, stop)| stop.note == note) {
        return Ok(Some(OwnBlock::Stop));
    }
    let rows: Vec<PrRow> = pr_rows(conn, task, item)?
        .into_iter()
        .filter(|row| row.note.as_deref() == Some(note))
        .collect();
    if let Some(question) = rows
        .iter()
        .find(|row| row.is_lost())
        .and_then(|row| row.question.clone())
    {
        return Ok(Some(OwnBlock::LostPrs(question)));
    }
    Ok((!rows.is_empty()).then_some(OwnBlock::Settled))
}

/// Blocks item `item` with `note`, in place of another block of the loop's own; somebody else's stays.
fn block_item(
    tx: &Transaction<'_>,
    task: TaskId,
    item: i64,
    note: &str,
    actor: Actor,
) -> Result<StopBlock, StoreError> {
    let now = load(tx, item)?.draft.status;
    if let Some(block) = now.block() {
        if own_block(tx, Some(task), item, &current_cycles(tx, item, Some(task))?)?.is_none() {
            return Ok(StopBlock::Other(block.reason));
        }
        if block.note.as_deref() == Some(note) {
            return Ok(StopBlock::Blocked);
        }
        lift(tx, Some(task), item, actor)?;
    }
    let target = Target::Blocked {
        reason: BlockReason::Decision,
        note: Some(note.to_owned()),
    };
    let request = BacklogMove {
        actor_task: Some(task),
        ..BacklogMove::new(target, BacklogActor::from_actor(actor, false), actor, true)
    };
    let before = load(tx, item)?;
    match check(tx, &before, &request) {
        Ok(allowed) => {
            write_move(tx, &before, &allowed, &request)?;
            Ok(StopBlock::Blocked)
        }
        Err(StoreError::BacklogRefused { reason, .. }) => Ok(StopBlock::Refused(reason)),
        Err(error) => Err(error),
    }
}

/// Takes the block off item `item`, which the caller knows to be the loop's own.
fn lift(
    tx: &Transaction<'_>,
    task: Option<TaskId>,
    item: i64,
    actor: Actor,
) -> Result<(), StoreError> {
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
    let allowed = check(tx, &before, &request)?;
    write_move(tx, &before, &allowed, &request)?;
    Ok(())
}

fn blocked_now(conn: &Connection, item: i64) -> Result<Option<BlockReason>, StoreError> {
    let status = load(conn, item)?.draft.status;
    Ok(status.block().map(|block| block.reason))
}

/// Takes a block of its own loop off the item of `task`, which the user released or which ends; a task without a loop is left
/// alone.
pub(crate) fn lift_block_of_released(
    tx: &Transaction<'_>,
    task: TaskId,
    actor: Actor,
) -> Result<(), StoreError> {
    let loaded = match load_loop(tx, task) {
        Ok(loaded) => loaded,
        Err(StoreError::NotALoop(_)) => return Ok(()),
        Err(error) => return Err(error),
    };
    if own_block(tx, Some(task), loaded.item, loaded.current())?.is_some() {
        lift(tx, Some(task), loaded.item, actor)?;
    }
    Ok(())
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

/// Whether `text` holds `url` as a whole: `.../pull/5` is not named by `.../pull/50`.
fn names_pr(text: &str, url: &str) -> bool {
    !url.is_empty()
        && text.match_indices(url).any(|(at, _)| {
            text.get(at + url.len()..)
                .and_then(|rest| rest.chars().next())
                .is_none_or(|next| !next.is_ascii_digit())
        })
}

/// A pull request recorded for the loop, with what is known of its loss.
struct PrRow {
    id: i64,
    pr: LoopPr,
    lost: bool,
    note: Option<String>,
    question: Option<String>,
}

impl PrRow {
    /// Whether the git host cannot resolve it and the user did not write it off.
    const fn is_lost(&self) -> bool {
        self.lost && !self.pr.written_off
    }
}

/// Every pull request recorded for the loop, oldest first; `task` is absent for an item no task works on.
fn pr_rows(conn: &Connection, task: Option<TaskId>, item: i64) -> Result<Vec<PrRow>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT id, url, state, written_off_at IS NOT NULL, lost_at IS NOT NULL, lost_note, lost_question
         FROM prs WHERE task_id IN ({LOOP_TASKS}) ORDER BY id"
    ))?;
    let mut rows = statement.query(params![task.map(|task| task.0), item])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        found.push(PrRow {
            id: row.get(0)?,
            pr: LoopPr {
                url: row.get(1)?,
                state: row.get::<_, String>(2)?.parse()?,
                written_off: row.get(3)?,
            },
            lost: row.get(4)?,
            note: row.get(5)?,
            question: row.get(6)?,
        });
    }
    Ok(found)
}

fn loop_prs(conn: &Connection, task: Option<TaskId>, item: i64) -> Result<Vec<LoopPr>, StoreError> {
    Ok(pr_rows(conn, task, item)?
        .into_iter()
        .map(|row| row.pr)
        .collect())
}

/// Counts the lost pull requests the user was asked about with `question` as closed; returns their URLs.
fn write_off(
    tx: &Transaction<'_>,
    task: Option<TaskId>,
    item: i64,
    question: &str,
    actor: Actor,
) -> Result<Vec<String>, StoreError> {
    let mut urls = Vec::new();
    for row in pr_rows(tx, task, item)? {
        if row.is_lost() && row.question.as_deref() == Some(question) {
            tx.execute(
                &format!(
                    "UPDATE prs SET state = 'closed', written_off_at = {NOW}, checked_at = {NOW} WHERE id = ?1"
                ),
                params![row.id],
            )?;
            urls.push(row.pr.url);
        }
    }
    if !urls.is_empty() {
        insert_event(
            tx,
            actor,
            task,
            None,
            EVENT_LOOP_PR_CLOSED,
            &serde_json::json!({ "item": item, "urls": urls }),
        )?;
    }
    Ok(urls)
}

fn decide(
    conn: &Connection,
    loaded: &LoadedLoop,
    limits: &LoopConfig,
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
            earlier: loaded.earlier,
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

    /// The other tasks of the loop `task` runs whose recorded pull request is open or written off, or whose session may still
    /// open one: what to ask the git host about before a start.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn loop_tasks_with_prs(&self, task: TaskId) -> Result<Vec<TaskId>, StoreError> {
        let item = self.loop_item(task)?;
        let mut statement = self.conn.prepare(&format!(
            "SELECT id FROM tasks t WHERE id != ?1 AND id IN ({LOOP_TASKS})
               AND (state NOT IN (?3, ?4) OR EXISTS (SELECT 1 FROM prs WHERE task_id = t.id 
                                                         AND (state = 'open' OR written_off_at IS NOT NULL)))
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

    /// The task whose loop `task` works in: itself, or the loop's session when `task` is a part of it.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn loop_of(&self, task: TaskId) -> Result<Option<TaskId>, StoreError> {
        let own = self.task(task)?;
        if own.loop_spec.is_some() {
            return Ok(Some(task));
        }
        match own.shape.parent() {
            Some(lead) if self.task(lead)?.loop_spec.is_some() => Ok(Some(lead)),
            _ => Ok(None),
        }
    }

    /// Whether the user answered `Good...` to a `Merge` ask of `task` or of its loop `owner` whose question names the pull
    /// request at `url`. A loop opens many pull requests, so an answer releases only the one it was asked about, and only
    /// the `Good` action consents: any other answer holds.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn loop_merge_answered(
        &self,
        owner: TaskId,
        task: TaskId,
        url: &str,
    ) -> Result<bool, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT question FROM asks
             WHERE task_id IN (?1, ?2) AND kind = 'review' AND answer LIKE 'good%'",
        )?;
        let questions = statement
            .query_map(params![owner.0, task.0], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(questions.iter().any(|question| names_pr(question, url)))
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
        limits: &LoopConfig,
    ) -> Result<Option<StartRefusal>, StoreError> {
        let loaded = load_loop(&self.conn, task)?;
        Ok(decide(&self.conn, &loaded, limits)?.err())
    }

    /// Where the loop of `task` stands for a session that went quiet; `None` for a task with no loop or a released one. A stop
    /// that no refused start recorded yet counts as [`LoopTurn::Next`], so the session calls `start` and gets its ask.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn loop_turn(
        &self,
        task: TaskId,
        limits: &LoopConfig,
    ) -> Result<Option<LoopTurn>, StoreError> {
        let loaded = match load_loop(&self.conn, task) {
            Ok(loaded) if loaded.task.keep => loaded,
            Ok(_) | Err(StoreError::NotALoop(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let turn = match decide(&self.conn, &loaded, limits)? {
            Ok(_) => LoopTurn::Next,
            Err(StartRefusal::Stopped(_)) if standing(loaded.current()).is_none() => LoopTurn::Next,
            Err(StartRefusal::CycleOpen(n)) => LoopTurn::Open(n),
            Err(_) => LoopTurn::Held,
        };
        let settled = matches!(
            own_block(&self.conn, Some(task), loaded.item, loaded.current())?,
            Some(OwnBlock::Settled)
        );
        Ok(Some(
            if !settled && blocked_now(&self.conn, loaded.item)?.is_some() {
                LoopTurn::Held
            } else {
                turn
            },
        ))
    }

    /// Whether `review` was requested while the open cycle of the loop of `task` ran; `false` with no open cycle, and `true` for a
    /// task with no loop.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn review_in_open_cycle(&self, task: TaskId, review: i64) -> Result<bool, StoreError> {
        let item = match self.loop_item(task) {
            Ok(item) => item,
            Err(StoreError::NotALoop(_)) => return Ok(true),
            Err(error) => return Err(error),
        };
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM reviews r JOIN loop_cycles c ON c.item_id = ?2
              WHERE r.id = ?1 AND c.ended_at IS NULL AND r.requested_at >= c.started_at)",
            params![review, item],
            |row| row.get(0),
        )?)
    }

    /// How many loop lines the tick typed into `task` since a cycle of it last started or ended.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn loop_lines_since_cycle(&self, task: TaskId) -> Result<u32, StoreError> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM events
             WHERE task_id = ?1 AND type = ?2 AND json_extract(data, '$.cause') IN ('next-cycle', 'cycle-open')
               AND id > coalesce((SELECT max(id) FROM events WHERE task_id = ?1 AND type = ?3), 0)",
            params![task.0, crate::EVENT_NUDGE, EVENT_LOOP_CYCLE],
            |row| row.get(0),
        )?)
    }

    /// The recorded stop of the loop of `task` that the user did not answer yet.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn standing_loop_stop(&self, task: TaskId) -> Result<Option<StandingStop>, StoreError> {
        let loaded = load_loop(&self.conn, task)?;
        Ok(standing(loaded.current()).map(|(last, stop)| StandingStop {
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
            .current()
            .iter()
            .filter_map(LoopCycle::stop)
            .any(|stop| stop.question(loaded.item) == question))
    }

    /// Takes the user's unblock of item `item` as the answer to what its loop's own block asks: a stop goes on
    /// ([`Store::continue_loop`]), lost pull requests count as closed ([`Store::answer_lost_prs`]). Returns whether it was one of
    /// them, the item then being unblocked; nothing is written for another block.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`], or a read or write error.
    pub fn answer_loop_by_unblock(&mut self, item: i64, actor: Actor) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let task = load(&tx, item)?.task.map(|task| TaskId(task.id));
        let cycles = current_cycles(&tx, item, task)?;
        match own_block(&tx, task, item, &cycles)? {
            Some(OwnBlock::Stop) => {
                go_on(&tx, item, task, None, actor)?;
            }
            Some(OwnBlock::LostPrs(question)) => {
                write_off(&tx, task, item, &question, actor)?;
                lift(&tx, task, item, actor)?;
            }
            Some(OwnBlock::Settled) | None => return Ok(false),
        }
        tx.commit()?;
        Ok(true)
    }

    /// Starts the loop's next cycle when [`check_start`] lets it: the row, an [`EVENT_LOOP_CYCLE`] and the ticket output
    /// in one transaction. A refusal logs [`EVENT_LOOP_CYCLE_REFUSED`]; one that stops the loop also records the stop on
    /// the last cycle and blocks the item as `decision`, unless something else blocks it. A block of the loop's own whose cause
    /// is settled is taken off first, whatever the start comes to.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn start_loop_cycle(
        &mut self,
        start: &CycleStart<'_>,
        limits: &LoopConfig,
        actor: Actor,
    ) -> Result<StartOutcome, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, start.task)?;
        let item = loaded.item;
        if matches!(
            own_block(&tx, Some(start.task), item, loaded.current())?,
            Some(OwnBlock::Settled)
        ) {
            lift(&tx, Some(start.task), item, actor)?;
        }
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
            of_loop: recorded.iter().any(|known| same_pr(&known.url, url)),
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

    /// Marks the pull requests `urls` of the loop of `task` as ones the git host cannot resolve, with the question the user is to
    /// answer about them, and blocks the item as `decision`, unless something else blocks it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error.
    pub fn hold_loop_on_lost_prs(
        &mut self,
        task: TaskId,
        urls: &[String],
        actor: Actor,
    ) -> Result<LostHold, StoreError> {
        let tx = self.conn.transaction()?;
        let item = load_loop(&tx, task)?.item;
        let question = lost_pr_question(item, urls);
        let note = lost_pr_note(urls);
        let block = block_item(&tx, task, item, &note, actor)?;
        for row in pr_rows(&tx, Some(task), item)? {
            if urls.contains(&row.pr.url) && row.pr.state != PullState::Merged {
                tx.execute(
                    &format!(
                        "UPDATE prs SET lost_at = coalesce(lost_at, {NOW}), lost_note = ?2, lost_question = ?3 WHERE id = ?1"
                    ),
                    params![row.id, note, question],
                )?;
            }
        }
        tx.commit()?;
        Ok(LostHold {
            item,
            question,
            block,
        })
    }

    /// Whether `question` is the ask about lost pull requests of the loop of `task`, answered or not.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn asks_about_lost_prs(&self, task: TaskId, question: &str) -> Result<bool, StoreError> {
        let item = self.loop_item(task)?;
        Ok(pr_rows(&self.conn, Some(task), item)?
            .iter()
            .any(|row| row.question.as_deref() == Some(question)))
    }

    /// The user's answer to `question` about lost pull requests of the loop of `task`: they count as closed until the git host
    /// resolves them again, the loop's own block goes, and with `release` (how, for the event) the standing session is released.
    /// One transaction; logs [`EVENT_LOOP_PR_CLOSED`]. Who may call it is the caller's check: only the user knows whether they
    /// are really over.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotALoop`], or a read or write error; nothing is written then.
    pub fn answer_lost_prs(
        &mut self,
        task: TaskId,
        question: &str,
        release: Option<&str>,
        actor: Actor,
    ) -> Result<Continued, StoreError> {
        let tx = self.conn.transaction()?;
        let loaded = load_loop(&tx, task)?;
        let item = loaded.item;
        let own = own_block(&tx, Some(task), item, loaded.current())?;
        let closed = write_off(&tx, Some(task), item, question, actor)?;
        if let Some(via) = release {
            clear_keep_in(&tx, task, via, actor)?;
        }
        let unblocked = match own {
            Some(OwnBlock::LostPrs(asked)) => asked == question || release.is_some(),
            Some(OwnBlock::Stop | OwnBlock::Settled) => release.is_some(),
            None => false,
        };
        if unblocked {
            lift(&tx, Some(task), item, actor)?;
        }
        let blocked = blocked_now(&tx, item)?;
        tx.commit()?;
        Ok(Continued {
            cleared: !closed.is_empty(),
            unblocked,
            blocked,
        })
    }

    /// Notes that the git host resolved the pull request at `url` of `task` again. In the host's own spelling (`same_spelling`)
    /// the row is the host's to keep once more; a row in another spelling stays as the user wrote it off, since the host's
    /// answer is recorded beside it.
    ///
    /// # Errors
    ///
    /// Returns the write error.
    pub fn pr_found_again(
        &mut self,
        task: TaskId,
        url: &str,
        same_spelling: bool,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE prs SET lost_at = NULL, written_off_at = CASE WHEN ?3 THEN NULL ELSE written_off_at END
             WHERE task_id = ?1 AND url = ?2",
            params![task.0, url, same_spelling],
        )?;
        Ok(())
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
        let Some((last, _)) = standing(loaded.current()) else {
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
    /// [`LoopSpec::with_goal`], so the old goal's metric goes with it. It stays the same loop, so the item's earlier tasks
    /// with the old goal and metric take the new ones too, which keeps their cycles in the current loop.
    ///
    /// # Errors
    ///
    /// As [`Store::continue_loop`], [`StoreError::NotALoop`], or [`StoreError::BadLoopSpec`] for a blank goal or `off`.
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
            tx.execute(
                "UPDATE tasks SET loop_goal = ?3, loop_metric = ?4
                 WHERE id IN (SELECT ?1 UNION SELECT task_id FROM loop_cycles WHERE item_id = ?2)
                   AND loop_goal = ?5 AND loop_metric IS ?6",
                params![
                    task.0,
                    loaded.item,
                    spec.goal(),
                    spec.metric(),
                    loaded.spec.goal(),
                    loaded.spec.metric()
                ],
            )?;
            tx.execute(
                "UPDATE backlog_items SET loop_goal = ?2, loop_metric = ?3 WHERE id = ?1 AND loop_goal IS NOT NULL",
                params![loaded.item, spec.goal(), spec.metric()],
            )?;
        }
        tx.commit()?;
        Ok(done)
    }
}

fn go_on(
    tx: &Transaction<'_>,
    item: i64,
    task: Option<TaskId>,
    goal: Option<&str>,
    actor: Actor,
) -> Result<Continued, StoreError> {
    let cycles = current_cycles(tx, item, task)?;
    let Some((last, _)) = standing(&cycles) else {
        return Ok(Continued::default());
    };
    let unblocked = matches!(own_block(tx, task, item, &cycles)?, Some(OwnBlock::Stop));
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
    if unblocked {
        lift(tx, task, item, actor)?;
    }
    Ok(Continued {
        cleared: true,
        unblocked,
        blocked: blocked_now(tx, item)?,
    })
}
