//! The WIP limits of the board's columns on the CLI and in the runners' output (`docs/decisions/2026-12-10-column-wip-limits.md`).

use std::io::Write;

use anyhow::Result;
use headwork_core::kanban::stage_name;
use headwork_core::wip::{ColumnKey, Wip};
use headwork_store::{EVENT_WIP_OVER, Store};
use serde_json::{Value, json};

use crate::ops::Env;

/// The column counts against their limits as one line: `In progress 4/5`, then each other limited column.
#[must_use]
pub fn line(wip: &Wip) -> String {
    let mut parts = vec![format!(
        "{} {}",
        stage_name(ColumnKey::InProgress.key()),
        wip.fraction(ColumnKey::InProgress)
    )];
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
                    "limit": wip.limit(column).map(std::num::NonZeroU32::get),
                    "over": wip.over(column),
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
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
        writeln!(
            out,
            "{:<12} {} ({limit}{flag})",
            stage_name(column.key()),
            wip.count(column)
        )?;
    }
    Ok(())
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
