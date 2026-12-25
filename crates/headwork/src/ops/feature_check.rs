//! The feature check of a numbered headwork item (`docs/feature-test.md`).
//!
//! 30 days after the last pull request of the item merged, a `For you` item "Feature check #N" opens with the figure then
//! and now (#841 decision 11). Its text says the default is deletion.
//!
//! No stored state: an item whose text is the check's title is the record that the check was opened.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use headwork_core::backlog::{
    BacklogActor, BacklogDraft, BacklogOwner, BacklogStatus, CHECK_AFTER_SECONDS, NUMBERED_PROJECT,
    NumberLine, check_notes, feature_check_title, number_of,
};
use headwork_core::numbers::Day;
use headwork_store::{BacklogFilter, MergedItem, Store};
use serde_json::Value;

use super::Env;
use super::numbers::{NumbersReport, Week, report};

/// How far back the merges are read: long enough that a tick that was down for weeks still finds the check due.
const WINDOW_DAYS: i64 = 60;

/// A figure of `week` for `project`, by its JSON key (`untouched_pct`), or by its path from the week when the key has dots
/// (`spend.unmanaged_pct`, `tick.tick_full_ms`), as text.
fn figure_in(week: &Week, project: &str, key: &str) -> Option<String> {
    let whole = serde_json::to_value(week).ok()?;
    let mine = whole
        .get("projects")?
        .as_array()?
        .iter()
        .find(|row| row.get("project").and_then(Value::as_str) == Some(project));
    let found = if key.contains('.') {
        whole.pointer(&format!("/{}", key.replace('.', "/")))
    } else {
        mine.and_then(|row| row.get(key))
            .or_else(|| whole.get("spend").and_then(|spend| spend.get(key)))
    }?;
    match found {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            Some(other.to_string())
        }
    }
}

/// Opens the check of every numbered headwork item whose last pull request merged 30 days or more before `now_s`
/// (seconds since the epoch) and has none yet; returns the checked items.
///
/// # Errors
///
/// Fails when the store cannot be read; an item whose check cannot be opened is listed in [`Opened::errors`] and the others
/// go on.
pub fn open_due(store: &mut Store, env: &Env<'_>, now_s: i64) -> Result<Opened> {
    let mut outcome = Opened::default();
    let since = Day::of_epoch(now_s - WINDOW_DAYS * 86_400).instant();
    let mut due = Vec::new();
    for merged in store.merged_items(&since)? {
        if merged.project != NUMBERED_PROJECT {
            continue;
        }
        let at = store
            .epoch_of(&merged.merged_at)
            .map_err(anyhow::Error::from)
            .and_then(|at| at.context("cannot read the time of a merge"));
        match at {
            Ok(at) if at + CHECK_AFTER_SECONDS <= now_s => due.push(merged),
            Ok(_) => {}
            Err(error) => outcome.errors.push((merged.item, error)),
        }
    }
    if due.is_empty() {
        return Ok(outcome);
    }
    let opened: BTreeSet<String> = store
        .backlog_items(&BacklogFilter::default())?
        .into_iter()
        .map(|item| item.draft.text)
        .collect();
    let mut figures = None;
    for merged in due {
        if opened.contains(&feature_check_title(merged.item)) {
            continue;
        }
        match open_one(store, env, &merged, &since, &mut figures) {
            Ok(true) => outcome.checked.push(merged.item),
            Ok(false) => {}
            Err(error) => outcome.errors.push((merged.item, error)),
        }
    }
    Ok(outcome)
}

/// Opens the check of one due item; false when the item names no figure to check.
fn open_one(
    store: &mut Store,
    env: &Env<'_>,
    merged: &MergedItem,
    since: &str,
    figures: &mut Option<NumbersReport>,
) -> Result<bool> {
    let title = feature_check_title(merged.item);
    let item = store.backlog_item(merged.item)?;
    let notes = item.draft.notes.join("\n");
    let brief = store.backlog_plan(merged.item)?.brief.unwrap_or_default();
    let Ok(line) = number_of([item.draft.text.as_str(), notes.as_str(), brief.as_str()]) else {
        return Ok(false);
    };
    let (then, now) = match &line {
        NumberLine::Figure { figure, .. } => {
            if figures.is_none() {
                *figures = Some(report(store, &env.config.usage, Some(since))?);
            }
            let weeks = figures
                .as_ref()
                .map(|all| all.weeks.as_slice())
                .unwrap_or_default();
            let then = weeks
                .iter()
                .find(|week| week.monday == merged.week)
                .and_then(|week| figure_in(week, &merged.project, figure));
            let now = weeks
                .iter()
                .rev()
                .find(|week| !week.partial)
                .and_then(|week| figure_in(week, &merged.project, figure));
            (then, now)
        }
        NumberLine::Exempt(_) => return Ok(false),
    };
    let draft = BacklogDraft {
        project: merged.project.clone(),
        section: None,
        text: title,
        notes: check_notes(
            merged.item,
            &item.draft.text,
            &line,
            (then.as_deref(), now.as_deref()),
        ),
        status: BacklogStatus::Backlog,
        owner: BacklogOwner::User,
        added: Some(store.backlog_today()?),
        not_before: None,
        due: None,
        done_on: None,
        done_note: None,
    };
    store.add_backlog_item_for(
        &draft,
        env.actor,
        BacklogActor::from_actor(env.actor, false),
        None,
    )?;
    Ok(true)
}

/// What one run of [`open_due`] did.
#[derive(Debug, Default)]
pub struct Opened {
    /// The items whose check was opened.
    pub checked: Vec<i64>,
    /// The items whose check could not be opened, with why.
    pub errors: Vec<(i64, anyhow::Error)>,
}

#[cfg(test)]
mod tests {
    use headwork_core::numbers::TickFigures;

    use super::*;
    use crate::ops::numbers::{AgentTools, Spend};

    #[test]
    fn a_tick_figure_is_read_by_its_path() {
        let week = Week {
            week: "2026-W52".to_owned(),
            monday: "2026-12-21".to_owned(),
            partial: false,
            spend: Spend::default(),
            tick: TickFigures {
                tick_full_spawns: Some(76),
                tick_full_ms: Some(67_737),
                tick_ms_per_hour: None,
            },
            tools: AgentTools::default(),
            projects: Vec::new(),
        };
        assert_eq!(
            figure_in(&week, "headwork", "tick.tick_full_ms").as_deref(),
            Some("67737"),
            "a recorded figure"
        );
        assert_eq!(
            figure_in(&week, "headwork", "tick.tick_ms_per_hour"),
            None,
            "a week with no pass"
        );
        assert!(
            figure_in(&week, "headwork", "tick.tick_full_spawns").is_some(),
            "spawns"
        );
    }
}
