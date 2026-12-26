//! The cycles of an improvement loop (`loop_cycles`): each start and end, decided by [`headwork_core::loop_cycle`] on facts
//! read in the same transaction that writes the row, its `loop-cycle` event and its ticket output.
//!
//! The cycles are numbered and counted per item, not per task, so a loop whose session was lost and started again keeps
//! its streaks and its day's cap.

use headwork_core::backlog::{LoopSpec, OutputKind};
use headwork_core::config::LoopConfig;
use headwork_core::loop_cycle::{
    CycleEnding, CycleOutcome, EndRefusal, LoopStop, PastCycle, StartFacts, check_start,
    cycle_line, cycle_title,
};
use headwork_core::{Actor, TaskState};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::outputs::{NewOutput, Replaces, add_output_with, task_items_in};
use crate::queries::{insert_event, load_task, machine_mode};
use crate::{NOW, Store, StoreError, Task, TaskId};

/// The event of a cycle that started or ended (`step`, `item`, `n`, and what the step recorded).
pub const EVENT_LOOP_CYCLE: &str = "loop-cycle";
/// The event of a cycle whose start was refused (`item`, `why`).
pub const EVENT_LOOP_CYCLE_REFUSED: &str = "loop-cycle-refused";
/// The event of the user letting a stopped loop go on (`item`, `n`, and `goal` when it is a new one).
pub const EVENT_LOOP_CONTINUED: &str = "loop-continued";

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
    /// When the user let the loop go on after it.
    pub continued_at: Option<String>,
}

impl LoopCycle {
    fn past(&self) -> PastCycle {
        PastCycle {
            n: self.n,
            pick: self.pick.clone(),
            outcome: self.outcome,
            metric: self.metric_value,
            continued: self.continued_at.is_some(),
        }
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
    /// Its pull request.
    pub pr: Option<&'a str>,
    /// The metric now.
    pub metric: Option<f64>,
}

fn load_loop(conn: &Connection, id: TaskId) -> Result<(Task, LoopSpec, i64), StoreError> {
    let task = load_task(conn, id)?;
    let spec = task
        .loop_spec
        .clone()
        .ok_or_else(|| StoreError::NotALoop(task.name.to_string()))?;
    let item = task_items_in(conn, id.0)?
        .single()
        .ok_or_else(|| StoreError::NotALoop(task.name.to_string()))?;
    Ok((task, spec, item))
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
            continued_at: row.get(11)?,
        },
        row.get(8)?,
    ))
}

fn cycles_of(conn: &Connection, item: i64) -> Result<Vec<LoopCycle>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT task_id, item_id, n, started_at, ended_at, pick, why, skipped, outcome, pr_url, metric_value, continued_at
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

fn open_pr(conn: &Connection, task: TaskId, item: i64) -> Result<Option<String>, StoreError> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT url FROM prs WHERE state = 'open' AND task_id IN ({LOOP_TASKS}) ORDER BY id LIMIT 1"
            ),
            params![task.0, item],
            |row| row.get(0),
        )
        .optional()?)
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
        load_loop(&self.conn, task).map(|(_, _, item)| item)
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

    /// The stop the loop of `task` stands in until the user answers.
    ///
    /// # Errors
    ///
    /// As [`Store::loop_item`].
    pub fn loop_stop(
        &self,
        task: TaskId,
        limits: LoopConfig,
    ) -> Result<Option<LoopStop>, StoreError> {
        let (_, spec, item) = load_loop(&self.conn, task)?;
        let past: Vec<PastCycle> = cycles_of(&self.conn, item)?
            .iter()
            .map(LoopCycle::past)
            .collect();
        Ok(LoopStop::of(&past, spec.metric().is_some(), limits))
    }

    /// Starts the loop's next cycle when [`check_start`] lets it: the row, an [`EVENT_LOOP_CYCLE`] and the ticket output
    /// in one transaction. A refusal logs [`EVENT_LOOP_CYCLE_REFUSED`] and writes nothing else.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::LoopStart`] with the refusal, [`StoreError::NotALoop`], or a read or write error.
    pub fn start_loop_cycle(
        &mut self,
        start: &CycleStart<'_>,
        limits: LoopConfig,
        actor: Actor,
    ) -> Result<LoopCycle, StoreError> {
        let tx = self.conn.transaction()?;
        let (task, spec, item) = load_loop(&tx, start.task)?;
        let past: Vec<PastCycle> = cycles_of(&tx, item)?.iter().map(LoopCycle::past).collect();
        let last_day: u32 = tx.query_row(
            "SELECT count(*) FROM loop_cycles
             WHERE item_id = ?1 AND started_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 day')",
            params![item],
            |row| row.get(0),
        )?;
        let open_pr = open_pr(&tx, start.task, item)?;
        let decided = check_start(
            &StartFacts {
                released: !task.keep,
                machine: machine_mode(&tx)?,
                dispatch_running: crate::dispatch::dispatch_in(&tx)?.is_running(),
                max_cycles: spec.max_cycles(),
                measured: spec.metric().is_some(),
                last_day,
                open_pr: open_pr.as_deref(),
                cycles: &past,
            },
            limits,
        );
        let n = match decided {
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
                tx.commit()?;
                return Err(StoreError::LoopStart(refusal));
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
            continued_at: None,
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
        store_output(&tx, &task, &cycle, actor)?;
        tx.commit()?;
        Ok(cycle)
    }

    /// Ends the loop's open cycle: the row, an [`EVENT_LOOP_CYCLE`] and the ticket output, which replaces the start's, in
    /// one transaction. A released or paused loop ends its cycle too. Whether the pull request really merged is the
    /// caller's check.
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
        let (task, spec, item) = load_loop(&tx, end.task)?;
        let cycles = cycles_of(&tx, item)?;
        let open = cycles
            .iter()
            .find(|cycle| cycle.outcome.is_none())
            .ok_or(EndRefusal::NoneOpen)?;
        if end.outcome == CycleOutcome::Merged {
            let url = end.pr.ok_or(EndRefusal::NoPr)?;
            if let Some(used) = cycles.iter().find(|cycle| {
                cycle.outcome == Some(CycleOutcome::Merged) && cycle.pr_url.as_deref() == Some(url)
            }) {
                return Err(EndRefusal::PrUsed {
                    url: url.to_owned(),
                    n: used.n,
                }
                .into());
            }
            if let (Some(command), None) = (spec.metric(), end.metric) {
                return Err(EndRefusal::NoMetric(command.to_owned()).into());
            }
        }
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
        store_output(&tx, &task, &cycle, actor)?;
        tx.commit()?;
        Ok(cycle)
    }

    /// Lets the stopped loop of `task` go on after its last cycle, with another `goal` when the user gave one (stored on
    /// the task and its item), and logs [`EVENT_LOOP_CONTINUED`]. Who may call it is the caller's check: only the user's
    /// answer clears a streak. Returns whether a stop stood; nothing is written when none did.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::BadLoopSpec`] for a blank goal, [`StoreError::NotALoop`], or a read or write error.
    pub fn continue_loop(
        &mut self,
        task: TaskId,
        goal: Option<&str>,
        limits: LoopConfig,
        actor: Actor,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let (_, spec, item) = load_loop(&tx, task)?;
        let past: Vec<PastCycle> = cycles_of(&tx, item)?.iter().map(LoopCycle::past).collect();
        let (Some(_), Some(last)) = (
            LoopStop::of(&past, spec.metric().is_some(), limits),
            past.last(),
        ) else {
            return Ok(false);
        };
        if let Some(goal) = goal {
            LoopSpec::new(goal, None, None)?;
            tx.execute(
                "UPDATE tasks SET loop_goal = ?2 WHERE id = ?1",
                params![task.0, goal],
            )?;
            tx.execute(
                &format!(
                    "UPDATE backlog_items SET loop_goal = ?2, updated_at = {NOW}
                     WHERE id = ?1 AND loop_goal IS NOT NULL"
                ),
                params![item, goal],
            )?;
        }
        tx.execute(
            &format!("UPDATE loop_cycles SET continued_at = {NOW} WHERE item_id = ?1 AND n = ?2"),
            params![item, last.n],
        )?;
        insert_event(
            &tx,
            actor,
            Some(task),
            None,
            EVENT_LOOP_CONTINUED,
            &serde_json::json!({ "item": item, "n": last.n, "goal": goal }),
        )?;
        tx.commit()?;
        Ok(true)
    }
}
