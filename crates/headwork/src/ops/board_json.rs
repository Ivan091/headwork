//! The one JSON shape of the board, shared by the `board` MCP tool and `headwork board --json`.

use anyhow::Result;
use headwork_core::Config;
use headwork_core::kanban::is_standing;
use headwork_store::Board;
use serde_json::{Value, json};

use crate::home::Home;

/// The board as JSON: its tasks (each with the effort it runs with), projects and asks, the `standing` sessions, plus
/// the `gates` line when a gate is busy.
///
/// # Errors
/// Fails when the board cannot be serialized.
pub fn board_value(
    home: &Home,
    config: &Config,
    store: &headwork_store::Store,
    mut board: Board,
) -> Result<Value> {
    super::console::live_only(&mut board);
    for entry in &mut board.tasks {
        entry.task.effort = Some(super::effort::of_task(home, config, &entry.task));
    }
    let standing: Vec<Value> = board
        .tasks
        .iter()
        .filter(|entry| is_standing(entry.task.keep, entry.task.state))
        .map(|entry| {
            let open = entry
                .pr
                .as_ref()
                .filter(|pr| pr.state == "open")
                .map(|pr| &pr.url);
            let pr = entry
                .loop_row
                .as_ref()
                .map_or(open, |row| row.open_pr.as_ref());
            let mut value = json!({
                "name": entry.task.name.to_string(),
                "project": entry.task.name.project().to_string(),
                "state": entry.task.state,
                "pr": pr,
                "age_s": entry.age_s,
            });
            if let (Some(row), Some(object)) = (&entry.loop_row, value.as_object_mut()) {
                object.insert("cycle".to_owned(), json!(row.cycle));
                object.insert("pick".to_owned(), json!(row.pick));
            }
            value
        })
        .collect();
    let mut value = serde_json::to_value(&board)?;
    if let Some(object) = value.as_object_mut() {
        object.insert("standing".to_owned(), Value::Array(standing));
        object.insert(
            "dispatch_waiting".to_owned(),
            serde_json::to_value(store.dispatch_waiting()?)?,
        );
        if let Some(line) = super::gate::board_line(home, &config.gates) {
            object.insert(
                "gates".to_owned(),
                Value::String(line.trim_end().to_owned()),
            );
        }
        if let Ok(wip) = super::kanban::wip(store) {
            let mut limits = super::limits::value(&wip);
            if let Some(map) = limits.as_object_mut()
                && let Ok(held) = store.in_progress_held_by_project()
            {
                map.insert(
                    "per_project".to_owned(),
                    super::limits::per_project_value(
                        config.dispatch.max_in_progress_per_project,
                        &held,
                    ),
                );
            }
            object.insert("limits".to_owned(), limits);
        }
    }
    Ok(value)
}
