//! The WIP limits of the board's columns on the CLI and in the runners' output (`docs/decisions/2026-12-10-column-wip-limits.md`).

use std::io::Write;
use std::num::NonZeroU32;

use anyhow::Result;
use headwork_core::Actor;
use headwork_core::kanban::stage_name;
use headwork_core::wip::{ColumnKey, Wip};
use headwork_store::{EVENT_WIP_OVER, Store, WipFull};
use serde_json::{Value, json};

use crate::ops::Env;

/// The column counts against their limits as one line: `In progress 3/5 · 2 waiting` (the waiting tasks hold no In progress
/// place), then each other limited column.
#[must_use]
pub fn line(wip: &Wip) -> String {
    let mut parts = vec![format!(
        "{} {}",
        stage_name(ColumnKey::InProgress.key()),
        wip.fraction(ColumnKey::InProgress)
    )];
    if wip.waiting() > 0 {
        parts.push(format!("{} waiting", wip.waiting()));
    }
    for column in ColumnKey::ALL {
        if column != ColumnKey::InProgress && wip.limit(column).is_some() {
            parts.push(format!(
                "{} {}",
                stage_name(column.key()),
                wip.fraction(column)
            ));
        }
    }
    let over: Vec<String> = ColumnKey::ALL
        .into_iter()
        .filter(|column| wip.over(*column))
        .map(|column| format!(" ({} over its limit)", stage_name(column.key())))
        .collect();
    parts.join(" · ") + &over.concat()
}

/// Every column's count, limit and whether it is over, by column key.
#[must_use]
pub fn value(wip: &Wip) -> Value {
    ColumnKey::ALL
        .into_iter()
        .map(|column| {
            (
                column.key().to_owned(),
                json!({
                    "count": wip.count(column),
                    "limit": wip.limit(column).map(NonZeroU32::get),
                    "over": wip.over(column),
                    "waiting": (column == ColumnKey::InProgress).then(|| wip.waiting()),
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The per-project In progress limit (`null` for none) and the cards each project holds, as the board's `limits.per_project`.
#[must_use]
pub fn per_project_value(limit: u32, held: &[(String, u32)]) -> Value {
    json!({
        "limit": (limit > 0).then_some(limit),
        "projects": held.iter().cloned().collect::<std::collections::BTreeMap<_, _>>(),
    })
}

/// The per-project part of the limits line: `per project 3 (headwork 2, me-sim 1)`, or `None` with no limit.
#[must_use]
pub fn per_project_line(limit: u32, held: &[(String, u32)]) -> Option<String> {
    if limit == 0 {
        return None;
    }
    let projects: Vec<String> = held
        .iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect();
    Some(if projects.is_empty() {
        format!("per project {limit}")
    } else {
        format!("per project {limit} ({})", projects.join(", "))
    })
}

/// What `headwork limit show` prints: every column with its count and limit.
///
/// # Errors
///
/// Returns the store's failure or a write error.
pub fn show(store: &Store, json_out: bool, out: &mut impl Write) -> Result<()> {
    let wip = super::kanban::wip(store)?;
    if json_out {
        serde_json::to_writer_pretty(&mut *out, &value(&wip))?;
        writeln!(out)?;
        return Ok(());
    }
    for column in ColumnKey::ALL {
        let limit = wip
            .limit(column)
            .map_or_else(|| "no limit".to_owned(), |limit| format!("limit {limit}"));
        let flag = if wip.over(column) { ", over" } else { "" };
        let waiting = if column == ColumnKey::InProgress && wip.waiting() > 0 {
            format!(", {} waiting", wip.waiting())
        } else {
            String::new()
        };
        writeln!(
            out,
            "{:<12} {} ({limit}{flag}{waiting})",
            stage_name(column.key()),
            wip.count(column)
        )?;
    }
    Ok(())
}

/// `headwork limit set`: the column's limit, by `actor`.
///
/// # Errors
///
/// Returns the store's failure.
pub fn set(
    store: &mut Store,
    column: ColumnKey,
    limit: NonZeroU32,
    actor: Actor,
) -> Result<String> {
    store.set_column_limit(column, limit, actor)?;
    Ok(format!("{column}: limit {limit}"))
}

/// `headwork limit clear`: the column's limit gone, by `actor`.
///
/// # Errors
///
/// Returns the store's failure.
pub fn clear(store: &mut Store, column: ColumnKey, actor: Actor) -> Result<String> {
    Ok(if store.clear_column_limit(column, actor)? {
        format!("{column}: limit cleared")
    } else {
        format!("{column}: no limit was set")
    })
}

/// Ends the stretch of each gating column that has room.
///
/// The next time the column is full it logs [`headwork_store::EVENT_WIP_FULL`] again. The runners call it with the
/// counts they read at the head of a pass; In progress also stays full while the claim
/// bound says so (an item in progress with no task yet counts there, not on the board).
///
/// # Errors
///
/// Returns the store's failure.
pub fn note_room(store: &mut Store, wip: &Wip) -> Result<()> {
    let bound_full = wip.limit(ColumnKey::InProgress).is_some_and(|limit| {
        store
            .in_progress_held()
            .is_ok_and(|held| held >= limit.get())
    });
    for column in [ColumnKey::InProgress, ColumnKey::NeedsYou] {
        let full = wip.at_limit(column) || (column == ColumnKey::InProgress && bound_full);
        if !full {
            store.note_wip_room(column)?;
        }
    }
    Ok(())
}

/// Logs that a runner skipped candidate `item` for a full column.
///
/// `runner` is `item` or `epic`; In progress or Needs you is at its limit. It logs one
/// [`headwork_store::EVENT_WIP_FULL`] for the stretch the column stays full, and returns whether it logged.
///
/// # Errors
///
/// Returns the store's failure.
pub fn note_full(
    store: &mut Store,
    env: &Env<'_>,
    wip: &Wip,
    runner: &str,
    item: i64,
) -> Result<bool> {
    let Some((column, limit)) = [ColumnKey::InProgress, ColumnKey::NeedsYou]
        .into_iter()
        .find(|column| wip.at_limit(*column))
        .and_then(|column| wip.limit(column).map(|limit| (column, limit)))
    else {
        return Ok(false);
    };
    Ok(store.note_wip_full(
        env.actor,
        &WipFull {
            column,
            count: wip.count(column),
            limit: limit.get(),
            runner,
            item: Some(item),
        },
    )?)
}

/// A manual start that finds the In progress column at its limit: it is never refused, it warns and logs [`EVENT_WIP_OVER`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overshoot {
    count: usize,
    limit: u32,
}

impl Overshoot {
    /// The overshoot a start now would make, or `None` when In progress has room or no limit.
    ///
    /// # Errors
    ///
    /// Returns the store's failure.
    pub fn check(store: &Store) -> Result<Option<Self>> {
        let wip = super::kanban::wip(store)?;
        Ok(wip
            .limit(ColumnKey::InProgress)
            .filter(|_| wip.at_limit(ColumnKey::InProgress))
            .map(|limit| Self {
                count: wip.count(ColumnKey::InProgress),
                limit: limit.get(),
            }))
    }

    /// Logs the overshoot of the start of `item` (`via` names the start) and returns the warning to print.
    ///
    /// # Errors
    ///
    /// Returns the store's failure.
    pub fn record(
        &self,
        store: &Store,
        env: &Env<'_>,
        via: &str,
        item: Option<i64>,
    ) -> Result<String> {
        store.append_event(
            env.actor,
            None,
            None,
            EVENT_WIP_OVER,
            &json!({
                "column": ColumnKey::InProgress.key(),
                "count": self.count,
                "limit": self.limit,
                "via": via,
                "item": item,
            }),
        )?;
        Ok(format!(
            "warning: In progress holds {} of {} cards; this start goes over the limit",
            self.count, self.limit
        ))
    }
}
