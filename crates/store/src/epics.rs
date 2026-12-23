//! The epic runner's store side (`docs/backlog.md`, section 13): the facts one epic's step is decided from, the claim of
//! a child before its spawn, the re-plan child with its `epic_replans` rows, and the churn block.
//!
//! Each write runs in an immediate transaction that reads what it decides on again, so two runners in two processes (a
//! tick and a close's finish) never claim one child twice, add two re-plans or block an epic twice.

use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogItem, BacklogOwner, BacklogStatus, BlockReason, EpicChild,
    EpicFacts, ItemKind, LinkedTask, Target, holds_triggers, lost_explore_child,
};
use headwork_core::{Actor, EXPLORE_KIND};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::backlog::{
    BacklogMove, EVENT_BACKLOG_MOVED, ItemShape, add_shaped, check, load, today, write_move,
    write_move_logged,
};
use crate::queries::insert_event;
use crate::{NOW, Store, StoreError, TaskId};

/// The event of a re-plan child the runner added (`epic`, `child`, `reason`, `causes`).
pub const EVENT_EPIC_REPLAN: &str = "epic-replan";

/// The event of an epic the runner blocked for the user's decision because its re-plan could never start (`epic`,
/// `note`).
pub const EVENT_EPIC_REPLAN_REFUSED: &str = "epic-replan-refused";

/// The event of an epic the runner blocked for the user's decision because a re-plan or planned exploration of it was
/// lost (`epic`, `child`, `note`).
pub const EVENT_EPIC_REPLAN_LOST: &str = "epic-replan-lost";

/// The event of an epic the runner blocked for the user's decision after too many re-plans (`epic`, `replans`).
pub const EVENT_EPIC_CHURN: &str = "epic-churn";

/// The event of a runner step that failed (`epic`, `child`, `error`); one is logged again only after a pass of that
/// epic went through without an error ([`EVENT_EPIC_RUNNER_OK`]).
pub const EVENT_EPIC_RUNNER_ERROR: &str = "epic-runner-error";

/// The event of an epic's first pass without an error after one that failed (`epic`): it ends the tick's
/// `epic-runner-error` finding and lets the same error be logged again.
pub const EVENT_EPIC_RUNNER_OK: &str = "epic-runner-ok";

/// The start of the block note of an epic blocked for churn: `epic-churn: <n> re-plans`. Only text for the user: the
/// churn block is recorded in `epic_churn_blocks`, never read back from the note.
const CHURN_NOTE: &str = "epic-churn";

/// The reason recorded for an explore child an explorer planned itself, which counts toward `max_replans` like a
/// re-plan a trigger added.
const PLANNED_EXPLORE: &str = "explore child planned by an explorer";

/// What a claim of a child found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpicClaim {
    /// The child moved to in progress with no task; the caller spawns its task and links it.
    Claimed(Box<BacklogItem>),
    /// The child is not to start now, and why: another runner took it, the epic moved, the limit is reached.
    Skipped(String),
}

/// A cause of a re-plan as its row records it: the blocked child and the event that blocked it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplanRow {
    /// The blocked child.
    pub item: i64,
    /// The `backlog-moved` event into its block, when one records it.
    pub event: Option<i64>,
}

/// A re-plan child to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReplan<'a> {
    /// The epic.
    pub epic: i64,
    /// The child as drafted, in the backlog.
    pub draft: &'a BacklogDraft,
    /// Its brief and kind (`explore`).
    pub shape: &'a ItemShape,
    /// The reason, one line.
    pub reason: &'a str,
    /// The causes; empty for "plan complete?".
    pub causes: &'a [ReplanRow],
}

fn is_explore(kind: Option<&str>) -> bool {
    kind == Some(EXPLORE_KIND)
}

/// Whether item `id`'s task kind is `explore`.
pub(crate) fn is_explore_item(conn: &Connection, id: i64) -> Result<bool, StoreError> {
    Ok(is_explore(task_kind(conn, id)?.as_deref()))
}

fn task_kind(conn: &Connection, id: i64) -> Result<Option<String>, StoreError> {
    Ok(conn.query_row(
        "SELECT task_kind FROM backlog_items WHERE id = ?1",
        params![id],
        |row| row.get(0),
    )?)
}

/// The id of the newest `backlog-moved` event that moved `item` into a block. A pause and the unpause that puts the block
/// back (`pause: true`) are skipped: the block a pause lays over keeps its own event, so an analysis block or a lost task
/// paused and resumed reads as before.
pub(crate) fn latest_block_event(conn: &Connection, item: i64) -> Result<Option<i64>, StoreError> {
    Ok(conn.query_row(
        "SELECT max(id) FROM events WHERE type = ?1 AND json_extract(data, '$.item') = ?2
         AND json_extract(data, '$.to') = 'blocked' AND json_extract(data, '$.pause') IS NOT 1",
        params![EVENT_BACKLOG_MOVED, item],
        |row| row.get(0),
    )?)
}

fn block_replanned(conn: &Connection, item: i64, event: Option<i64>) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM epic_replans WHERE cause_item = ?1 AND cause_event IS ?2)",
        params![item, event],
        |row| row.get(0),
    )?)
}

fn replan_counted(conn: &Connection, child: i64) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM epic_replans WHERE child_id = ?1)",
        params![child],
        |row| row.get(0),
    )?)
}

fn counted_replans(conn: &Connection, epic: i64) -> Result<u32, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT count(DISTINCT child_id) FROM epic_replans WHERE epic_id = ?1 AND cleared_at IS NULL",
        params![epic],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

pub(crate) fn explorer_live(conn: &Connection, epic: &BacklogItem) -> Result<bool, StoreError> {
    let by_role: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM tasks WHERE epic_id = ?1 AND state NOT IN ('closed', 'dropped', 'failed'))",
        params![epic.id],
        |row| row.get(0),
    )?;
    Ok(by_role || epic.task.as_ref().is_some_and(LinkedTask::is_live))
}

/// Whether `running` non-explore children in progress fill the stage cap `cap` (0: no limit): the one rule of every start
/// of a child, the runner's claims and a start by hand alike.
pub(crate) fn cap_reached(running: usize, cap: u32) -> bool {
    cap != 0 && running >= usize::try_from(cap).unwrap_or(usize::MAX)
}

/// The children of epic `epic` other than `except` that are in progress and not `explore`: its live stages.
pub(crate) fn live_stages(
    conn: &Connection,
    epic: i64,
    except: i64,
) -> Result<Vec<BacklogItem>, StoreError> {
    let ids: Vec<i64> = conn
        .prepare(
            "SELECT id FROM backlog_items WHERE parent_id = ?1 AND id != ?2 AND status = 'in_progress'
             AND COALESCE(task_kind, '') != ?3 ORDER BY id",
        )?
        .query_map(params![epic, except, EXPLORE_KIND], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| load(conn, id)).collect()
}

/// Why starting `item` would break the stage cap `cap` of its epic, naming the live stages, or `None` when it may start:
/// it is no child of an epic, it is `explore` or in progress already, the cap is 0, or fewer than `cap` other non-explore
/// children of the epic are in progress.
pub(crate) fn stage_cap_refusal(
    conn: &Connection,
    item: &BacklogItem,
    cap: u32,
) -> Result<Option<String>, StoreError> {
    let Some(epic) = item.parent else {
        return Ok(None);
    };
    if cap == 0 || item.draft.status == BacklogStatus::InProgress || is_explore_item(conn, item.id)?
    {
        return Ok(None);
    }
    if load(conn, epic)?.kind != ItemKind::Epic {
        return Ok(None);
    }
    let live = live_stages(conn, epic, item.id)?;
    if !cap_reached(live.len(), cap) {
        return Ok(None);
    }
    let named: Vec<String> = live
        .iter()
        .map(|stage| format!("stage #{} ({})", stage.id, stage.draft.text))
        .collect();
    let id = item.id;
    Ok(Some(if cap == 1 {
        format!(
            "epic #{epic} runs one stage at a time in this project: {} is live; start #{id} once it is done",
            named.join(", ")
        )
    } else {
        format!(
            "epic #{epic} runs at most {cap} stages at a time in this project: {} are live; start #{id} once one is done",
            named.join(", ")
        )
    }))
}

/// The children of `epic` with `status`, split into explore children and the rest.
pub(crate) fn children_in(
    conn: &Connection,
    epic: i64,
    status: &str,
) -> Result<(usize, usize), StoreError> {
    let kinds: Vec<Option<String>> = conn
        .prepare("SELECT task_kind FROM backlog_items WHERE parent_id = ?1 AND status = ?2")?
        .query_map(params![epic, status], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let explore = kinds
        .iter()
        .filter(|kind| is_explore(kind.as_deref()))
        .count();
    Ok((explore, kinds.len() - explore))
}

/// The facts of `epic`'s step, read on `conn` ([`Store::epic_facts`]).
fn gather(
    conn: &Connection,
    epic: i64,
    skip: &impl Fn(&str, Option<&str>) -> Option<String>,
) -> Result<EpicFacts, StoreError> {
    let item = load(conn, epic)?;
    let ids: Vec<i64> = conn
        .prepare("SELECT id FROM backlog_items WHERE parent_id = ?1 ORDER BY position, id")?
        .query_map(params![epic], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut children = Vec::with_capacity(ids.len());
    for id in ids {
        let child = load(conn, id)?;
        let blocked = child.draft.status.block().is_some();
        let block_event = if blocked {
            latest_block_event(conn, child.id)?
        } else {
            None
        };
        let kind = task_kind(conn, child.id)?;
        children.push(EpicChild {
            id: child.id,
            explore: is_explore(kind.as_deref()),
            agent: child.draft.owner == BacklogOwner::Agent,
            not_before: child.draft.not_before.clone(),
            skip: skip(&child.draft.project, kind.as_deref()),
            block_replanned: blocked && block_replanned(conn, child.id, block_event)?,
            replan_counted: replan_counted(conn, child.id)?,
            block_event,
            text: child.draft.text,
            status: child.draft.status,
        });
    }
    Ok(EpicFacts {
        epic,
        explorer_live: explorer_live(conn, &item)?,
        children,
        replans: counted_replans(conn, epic)?,
        replan_refusal: skip(&item.draft.project, Some(EXPLORE_KIND)),
        today: today(conn)?,
    })
}

impl Store {
    /// What the runner decides epic `epic`'s step from: whether an explorer of it is live, each child with its status,
    /// kind, owner, first day and block cause, the counted re-plans and today. `skip` says why the runner may not start a child of a
    /// project and task kind (as stored, none when unset), or nothing when it may.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read error.
    pub fn epic_facts(
        &self,
        epic: i64,
        skip: impl Fn(&str, Option<&str>) -> Option<String>,
    ) -> Result<EpicFacts, StoreError> {
        gather(&self.conn, epic, &skip)
    }

    /// Claims child `child` for a start: in one immediate transaction it reads the child again and moves it from the
    /// backlog to in progress with no task, as headwork, through the status guard. It skips (and changes nothing) unless
    /// the child is in the backlog, its epic is in progress, no explore child of the epic is in progress (it holds the
    /// epic, its task perhaps not yet created), and, for a child that is not `explore`, fewer than `max_parallel` (0: no
    /// limit) non-explore children are. An explore child no trigger added (an explorer planned it) records an
    /// `epic_replans` row with no cause, so a chain of explorers counts toward `max_replans`.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_epic_child(
        &mut self,
        child: i64,
        max_parallel: u32,
        by: Actor,
    ) -> Result<EpicClaim, StoreError> {
        self.claim_epic_child_within(child, max_parallel, by, 0)
    }

    /// [`Store::claim_epic_child`] that also skips when the child's project already holds `per_project` In progress cards
    /// (0: no per-project limit).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read or write error.
    pub fn claim_epic_child_within(
        &mut self,
        child: i64,
        max_parallel: u32,
        by: Actor,
        per_project: u32,
    ) -> Result<EpicClaim, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, child)?;
        let Some(epic) = item.parent else {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} is not a child of an epic"
            )));
        };
        if item.draft.status != BacklogStatus::Backlog {
            return Ok(EpicClaim::Skipped(format!(
                "#{child} is {}, not in the backlog",
                item.draft.status.kind()
            )));
        }
        let parent = load(&tx, epic)?;
        if parent.kind != ItemKind::Epic || parent.draft.status != BacklogStatus::InProgress {
            return Ok(EpicClaim::Skipped(format!(
                "epic #{epic} is not in progress"
            )));
        }
        let (explore_running, others_running) = children_in(&tx, epic, "in_progress")?;
        if explore_running > 0 {
            return Ok(EpicClaim::Skipped(format!(
                "an explore child of epic #{epic} is in progress: it holds the epic"
            )));
        }
        let explore = is_explore(task_kind(&tx, child)?.as_deref());
        if !explore && cap_reached(others_running, max_parallel) {
            return Ok(EpicClaim::Skipped(format!(
                "epic #{epic} has {others_running} children in progress, max_parallel {max_parallel}"
            )));
        }
        if let Some(why) =
            crate::column_limits::in_progress_refusal(&tx, by, "epic", child, per_project)?
        {
            tx.commit()?;
            return Ok(EpicClaim::Skipped(why));
        }
        let request = BacklogMove::new(Target::InProgress, BacklogActor::Headwork, by, true);
        let step = match check(&tx, &item, &request) {
            Ok(step) => step,
            Err(StoreError::BacklogRefused { reason, .. }) => {
                return Ok(EpicClaim::Skipped(format!("#{child}: {reason}")));
            }
            Err(error) => return Err(error),
        };
        let claimed = write_move(&tx, &item, &step, &request)?;
        if explore {
            tx.execute(
                &format!(
                    "INSERT INTO epic_replans (epic_id, child_id, cause_item, cause_event, reason, created_at)
                     SELECT ?1, ?2, NULL, NULL, ?3, {NOW}
                     WHERE NOT EXISTS (SELECT 1 FROM epic_replans WHERE child_id = ?2)"
                ),
                params![epic, child, PLANNED_EXPLORE],
            )?;
        }
        tx.commit()?;
        Ok(EpicClaim::Claimed(Box::new(claimed)))
    }

    /// Adds a re-plan child to an epic and records one `epic_replans` row per cause (one with no cause for "plan
    /// complete?"), logging `backlog-added` and `epic-replan`, in one immediate transaction. Adds nothing and returns
    /// `None` when the epic is not in progress or an explore child of it holds the triggers (in the backlog or in
    /// progress, [`holds_triggers`] with `skip` as the runner's refusal: another runner added one).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such epic, [`StoreError::BacklogAddRefused`] or
    /// [`StoreError::InvalidBacklogItem`] for a draft the store refuses, or a read or write error.
    pub fn add_epic_replan(
        &mut self,
        replan: &NewReplan<'_>,
        skip: impl Fn(&str, Option<&str>) -> Option<String>,
        by: Actor,
    ) -> Result<Option<BacklogItem>, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let epic = load(&tx, replan.epic)?;
        if epic.draft.status != BacklogStatus::InProgress {
            return Ok(None);
        }
        let facts = gather(&tx, replan.epic, &skip)?;
        if facts
            .children
            .iter()
            .any(|child| holds_triggers(child, &facts.today))
            || lost_explore_child(&facts.children).is_some()
        {
            return Ok(None);
        }
        let child = add_shaped(
            &tx,
            replan.draft,
            by,
            BacklogActor::Headwork,
            None,
            replan.shape,
        )?;
        let rows: Vec<(Option<i64>, Option<i64>)> = if replan.causes.is_empty() {
            vec![(None, None)]
        } else {
            replan
                .causes
                .iter()
                .map(|cause| (Some(cause.item), cause.event))
                .collect()
        };
        for (item, event) in rows {
            tx.execute(
                &format!(
                    "INSERT INTO epic_replans (epic_id, child_id, cause_item, cause_event, reason, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, {NOW})"
                ),
                params![replan.epic, child.id, item, event, replan.reason],
            )?;
        }
        let causes: Vec<i64> = replan.causes.iter().map(|cause| cause.item).collect();
        insert_event(
            &tx,
            by,
            None,
            None,
            EVENT_EPIC_REPLAN,
            &serde_json::json!({
                "epic": replan.epic,
                "child": child.id,
                "reason": replan.reason,
                "causes": causes,
            }),
        )?;
        tx.commit()?;
        Ok(Some(child))
    }

    /// Blocks an epic in progress for the user's decision with `note` because its due re-plan could never start, and logs
    /// `epic-replan-refused`, in one immediate transaction. Returns `None` when the epic is no longer in progress.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, [`StoreError::BacklogRefused`] when the guard
    /// refuses, or a read or write error.
    pub fn block_epic_replan_refused(
        &mut self,
        epic: i64,
        note: &str,
        by: Actor,
    ) -> Result<Option<BacklogItem>, StoreError> {
        self.block_epic_decision(
            epic,
            note,
            EVENT_EPIC_REPLAN_REFUSED,
            &serde_json::json!({ "epic": epic, "note": note }),
            by,
        )
    }

    /// Blocks an epic in progress for the user's decision with `note` because explore child `child` (a re-plan or a planned
    /// exploration) is lost, and logs `epic-replan-lost`, in one immediate transaction. Returns `None` when the epic is no
    /// longer in progress.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, [`StoreError::BacklogRefused`] when the guard
    /// refuses, or a read or write error.
    pub fn block_epic_replan_lost(
        &mut self,
        epic: i64,
        child: i64,
        note: &str,
        by: Actor,
    ) -> Result<Option<BacklogItem>, StoreError> {
        self.block_epic_decision(
            epic,
            note,
            EVENT_EPIC_REPLAN_LOST,
            &serde_json::json!({ "epic": epic, "child": child, "note": note }),
            by,
        )
    }

    fn block_epic_decision(
        &mut self,
        epic: i64,
        note: &str,
        event: &str,
        payload: &serde_json::Value,
        by: Actor,
    ) -> Result<Option<BacklogItem>, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, epic)?;
        if item.draft.status != BacklogStatus::InProgress {
            return Ok(None);
        }
        let request = BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some(note.to_owned()),
            },
            BacklogActor::Headwork,
            by,
            true,
        );
        let step = check(&tx, &item, &request)?;
        let blocked = write_move(&tx, &item, &step, &request)?;
        insert_event(&tx, by, None, None, event, payload)?;
        tx.commit()?;
        Ok(Some(blocked))
    }

    /// Blocks an epic in progress for the user's decision after `replans` re-plans (note `epic-churn: <n> re-plans`),
    /// clears its counted `epic_replans` rows and logs `epic-churn`, in one immediate transaction. Returns `None` when the
    /// epic is no longer in progress (another runner blocked it first).
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, [`StoreError::BacklogRefused`] when the guard
    /// refuses, or a read or write error.
    pub fn block_epic_churn(
        &mut self,
        epic: i64,
        replans: u32,
        by: Actor,
    ) -> Result<Option<BacklogItem>, StoreError> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = load(&tx, epic)?;
        if item.draft.status != BacklogStatus::InProgress {
            return Ok(None);
        }
        let note = format!("{CHURN_NOTE}: {replans} re-plans");
        let request = BacklogMove::new(
            Target::Blocked {
                reason: BlockReason::Decision,
                note: Some(note),
            },
            BacklogActor::Headwork,
            by,
            true,
        );
        let step = check(&tx, &item, &request)?;
        let (blocked, event) = write_move_logged(&tx, &item, &step, &request)?;
        tx.execute(
            &format!("INSERT INTO epic_churn_blocks (epic_id, event_id, created_at) VALUES (?1, ?2, {NOW})"),
            params![epic, event],
        )?;
        tx.execute(
            &format!(
                "UPDATE epic_replans SET cleared_at = {NOW} WHERE epic_id = ?1 AND cleared_at IS NULL"
            ),
            params![epic],
        )?;
        insert_event(
            &tx,
            by,
            None,
            None,
            EVENT_EPIC_CHURN,
            &serde_json::json!({ "epic": epic, "replans": replans }),
        )?;
        tx.commit()?;
        Ok(Some(blocked))
    }

    /// Whether epic `epic` is blocked by the runner's churn cap: blocked, and the `backlog-moved` event into its current
    /// block is one [`Store::block_epic_churn`] recorded in `epic_churn_blocks`. A block by anyone else, whatever its note,
    /// is not.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::UnknownBacklogItem`] when there is no such item, or a read error.
    pub fn epic_churn_blocked(&self, epic: i64) -> Result<bool, StoreError> {
        if load(&self.conn, epic)?.draft.status.block().is_none() {
            return Ok(false);
        }
        let Some(event) = latest_block_event(&self.conn, epic)? else {
            return Ok(false);
        };
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM epic_churn_blocks WHERE epic_id = ?1 AND event_id = ?2)",
            params![epic, event],
            |row| row.get(0),
        )?)
    }

    /// Whether the epic runner already re-planned the block `item` is in now: an `epic_replans` row names the item and
    /// its newest move into a block.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn block_replanned_now(&self, item: i64) -> Result<bool, StoreError> {
        if load(&self.conn, item)?.draft.status.block().is_none() {
            return Ok(false);
        }
        let event = latest_block_event(&self.conn, item)?;
        block_replanned(&self.conn, item, event)
    }

    /// The children of `epic` headwork claimed more than `grace_s` seconds ago that are still in progress with no task:
    /// the newest move of each into `in_progress` was headwork's, and no link followed. A child a user moved there by
    /// hand is not one.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn stale_epic_claims(&self, epic: i64, grace_s: u32) -> Result<Vec<i64>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT t.id FROM backlog_items t
                 JOIN events e ON e.id = (
                     SELECT max(id) FROM events WHERE type = ?2 AND json_extract(data, '$.item') = t.id
                     AND json_extract(data, '$.to') = 'in_progress')
                 WHERE t.parent_id = ?1 AND t.status = 'in_progress' AND t.task_id IS NULL
                 AND json_extract(e.data, '$.actor') = 'headwork'
                 AND e.at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds')
                 ORDER BY t.id",
            )?
            .query_map(params![epic, EVENT_BACKLOG_MOVED, grace_s], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    /// Whether headwork moved item `id` into progress at most `grace_s` seconds ago: a claim whose spawn may still run.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn claimed_within(&self, id: i64, grace_s: u32) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events e WHERE e.id = (
                 SELECT max(id) FROM events WHERE type = ?2 AND json_extract(data, '$.item') = ?1
                 AND json_extract(data, '$.to') = 'in_progress')
             AND json_extract(e.data, '$.actor') = 'headwork'
             AND e.at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ?3 || ' seconds'))",
            params![id, EVENT_BACKLOG_MOVED, grace_s],
            |row| row.get(0),
        )?)
    }

    /// The newest live task of `project` whose slug is `base` (`e<epic>-<child>`, `i<id>` or the older `item-<id>`, the id part of a runner
    /// name) or `base-` followed by anything: the topic words, a `-<number>` re-spawn suffix, or both. A title edited
    /// after the spawn does not change the match. `e7-1` does not match `e7-12-x`. Case-sensitive.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn live_task_runner_named(
        &self,
        project: &str,
        base: &str,
    ) -> Result<Option<TaskId>, StoreError> {
        Ok(self
            .conn
            .prepare(
                "SELECT id FROM tasks WHERE project = ?1
                 AND (slug = ?2 OR substr(slug, 1, length(?2) + 1) = ?2 || '-')
                 AND state NOT IN ('closed', 'dropped', 'failed') ORDER BY id DESC LIMIT 1",
            )?
            .query_map(params![project, base], |row| row.get(0))?
            .next()
            .transpose()?
            .map(TaskId))
    }

    /// Whether the runner already logged `error` for `epic` and `child` since the epic's last error-free pass, so it is
    /// not logged again.
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn runner_error_logged(
        &self,
        epic: Option<i64>,
        child: Option<i64>,
        error: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.epic') IS ?3
             AND json_extract(data, '$.child') IS ?4 AND json_extract(data, '$.error') = ?5
             AND id > coalesce((SELECT max(id) FROM events WHERE type = ?2 AND json_extract(data, '$.epic') IS ?3), 0))",
            params![EVENT_EPIC_RUNNER_ERROR, EVENT_EPIC_RUNNER_OK, epic, child, error],
            |row| row.get(0),
        )?)
    }

    /// The error of `epic`'s newest runner status event when that is an [`EVENT_EPIC_RUNNER_ERROR`] (not followed by an
    /// [`EVENT_EPIC_RUNNER_OK`]): the epic's runner is failing. `None` asks about the pass itself (events with no epic).
    ///
    /// # Errors
    ///
    /// Returns a read error, or the JSON error of a bad event.
    pub fn runner_failing(&self, epic: Option<i64>) -> Result<Option<String>, StoreError> {
        let latest: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT type, data FROM events WHERE type IN (?1, ?2) AND json_extract(data, '$.epic') IS ?3
                 ORDER BY id DESC LIMIT 1",
                params![EVENT_EPIC_RUNNER_ERROR, EVENT_EPIC_RUNNER_OK, epic],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((kind, data)) = latest.filter(|(kind, _)| kind == EVENT_EPIC_RUNNER_ERROR) else {
            return Ok(None);
        };
        drop(kind);
        let data: serde_json::Value = serde_json::from_str(&data)?;
        Ok(Some(
            data.get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ))
    }

    /// Whether an event of `kind` names backlog item `item` (`data.item`).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn item_event_logged(&self, kind: &str, item: i64) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.item') = ?2 LIMIT 1",
                params![kind, item],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some())
    }

    /// Whether an event of `kind` names the pull request at `url` (`data.url`).
    ///
    /// # Errors
    ///
    /// Returns a read error.
    pub fn url_event_logged(&self, kind: &str, url: &str) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM events WHERE type = ?1 AND json_extract(data, '$.url') = ?2 LIMIT 1",
                params![kind, url],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some())
    }
}
