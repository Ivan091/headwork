//! `headwork review show`: the findings of one review and the history of each resolution.

use std::io::Write;

use anyhow::{Context, Result};
use headwork_store::{FindingEvent, FindingRow, Store};
use serde::Serialize;

/// One finding with the changes of its resolution, oldest first.
#[derive(Debug, Serialize)]
struct Shown<'a> {
    #[serde(flatten)]
    finding: &'a FindingRow,
    history: Vec<&'a FindingEvent>,
}

/// Writes the review's findings and their history, as text or JSON.
///
/// # Errors
///
/// Returns an error when the review does not exist, or on a read or write failure.
pub fn show(store: &Store, review: i64, json: bool, out: &mut impl Write) -> Result<()> {
    let row = store
        .review(review)?
        .with_context(|| format!("no review {review}"))?;
    let findings = store.review_findings(review)?;
    let events = store.review_finding_events(review)?;
    let shown: Vec<Shown<'_>> = findings
        .iter()
        .map(|finding| Shown {
            finding,
            history: events
                .iter()
                .filter(|event| event.finding == finding.id)
                .collect(),
        })
        .collect();
    if json {
        let value = serde_json::json!({
            "review": row.id,
            "flow": row.flow,
            "round": row.round,
            "state": row.state.as_str(),
            "history_starts_at": events.first().map(|event| event.at.as_str()),
            "findings": shown,
        });
        writeln!(out, "{}", serde_json::to_string_pretty(&value)?)?;
        return Ok(());
    }
    writeln!(
        out,
        "review {} ({}, level {}, round {}, {}): {} finding(s)",
        row.id,
        row.flow,
        row.level.number(),
        row.round,
        row.state.as_str(),
        findings.len()
    )?;
    for item in &shown {
        let finding = item.finding;
        let place = finding.file.as_deref().map_or_else(String::new, |file| {
            finding
                .line
                .map_or_else(|| format!(" {file}"), |line| format!(" {file}:{line}"))
        });
        writeln!(
            out,
            "\nfinding {}  round {}  {}  [{}]{place}  {}",
            finding.id,
            finding.round,
            finding.node,
            finding.severity.as_str(),
            finding
                .resolution
                .map_or("undelivered", |resolution| resolution.as_str()),
        )?;
        writeln!(out, "  {}", finding.summary)?;
        if let Some(note) = &finding.note {
            writeln!(out, "  note: {note}")?;
        }
        if item.history.is_empty() {
            if finding.resolution.is_some() {
                match events.first() {
                    Some(first) => writeln!(out, "  history starts at {}", first.at)?,
                    None => writeln!(out, "  no history recorded")?,
                }
            }
            continue;
        }
        for event in &item.history {
            writeln!(
                out,
                "  round {}  {} -> {}  by {}  at {}{}",
                event.round,
                event.from.as_deref().unwrap_or("none"),
                event.to,
                event.by,
                event.at,
                event
                    .note
                    .as_deref()
                    .map_or_else(String::new, |note| format!("  ({note})")),
            )?;
        }
    }
    Ok(())
}
