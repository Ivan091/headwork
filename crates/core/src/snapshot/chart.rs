//! The Mermaid dependency chart of one epic.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{ItemLine, View, cell};

/// The fewest links between open items an epic needs for a chart.
const LINKS: usize = 3;

const CLASSES: &str = "    classDef run fill:#2e7d32,color:#fff,stroke:#1b5e20
    classDef date fill:#1565c0,color:#fff,stroke:#0d47a1
    classDef wait fill:#616161,color:#fff,stroke:#424242";

/// A value made safe for a quoted Mermaid label; `#` goes first since the other escapes write it.
fn label(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .replace("&lt;", "<")
        .replace('#', "#35;")
        .replace('"', "#quot;")
        .replace('<', "#lt;")
        .replace('>', "#gt;")
        .replace('`', "'")
}

pub(super) fn write(text: &mut String, view: &View<'_>, epic: &ItemLine) {
    let links: Vec<(i64, i64)> = view
        .input
        .items
        .iter()
        .filter(|item| item.parent == Some(epic.id))
        .flat_map(|item| {
            item.waits
                .iter()
                .filter(|dep| view.items.contains_key(dep))
                .map(|&dep| (dep, item.id))
        })
        .collect();
    if links.len() < LINKS {
        return;
    }
    let nodes: BTreeSet<i64> = links
        .iter()
        .flat_map(|&(from, to)| std::iter::once(from).chain(std::iter::once(to)))
        .collect();
    let _ = writeln!(
        text,
        "**#{} {}** (green runs, blue has a date, grey waits)\n\n```mermaid\nflowchart LR",
        epic.id,
        cell(&epic.title)
    );
    for item in nodes.iter().filter_map(|id| view.items.get(id)) {
        let class = if view.running.contains(&item.id) {
            "run"
        } else if item.not_before.is_some() || item.due.is_some() {
            "date"
        } else {
            "wait"
        };
        let _ = writeln!(
            text,
            "    n{}[\"{}\"]:::{class}",
            item.id,
            label(&format!("#{} {}", item.id, item.title))
        );
    }
    for (from, to) in links {
        let _ = writeln!(text, "    n{from} --> n{to}");
    }
    let _ = writeln!(text, "{CLASSES}\n```\n");
}
