//! The one JSON shape of the board, shared by the `board` MCP tool and `headwork board --json`.

use anyhow::Result;
use headwork_core::Config;
use headwork_store::Board;
use serde_json::Value;

use crate::home::Home;

/// The board as JSON: its tasks (each with the effort it runs with), projects and asks, plus the `gates` line when a gate is busy and
/// `rc_leftovers` when the count can be read.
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
    let mut value = serde_json::to_value(&board)?;
    if let Some(object) = value.as_object_mut() {
        if let Some(line) = super::gate::board_line(home, &config.gates) {
            object.insert(
                "gates".to_owned(),
                Value::String(line.trim_end().to_owned()),
            );
        }
        if let Ok(wip) = super::kanban::wip(store) {
            object.insert("limits".to_owned(), super::limits::value(&wip));
        }
        if let Ok(count) = super::leftovers::count(store, config) {
            object.insert("rc_leftovers".to_owned(), Value::from(count));
        }
    }
    Ok(value)
}
