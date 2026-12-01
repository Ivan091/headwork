//! The ticket page as text: one backlog item with its fields, links, tasks and what those tasks left behind
//! (`docs/backlog.md`, section "Tickets").

use std::collections::BTreeMap;
use std::fmt::Write as _;

use headwork_store::{ItemOutput, ItemOutputs, ItemRef, ItemView};

const RECAP_LINES: usize = 10;

fn section(text: &mut String, title: &str, lines: &[String]) {
    let _ = writeln!(text, "\n{title}");
    if lines.is_empty() {
        text.push_str("  none\n");
    }
    for line in lines {
        let _ = writeln!(text, "  {line}");
    }
}

fn field(lines: &mut Vec<String>, name: &str, value: Option<&str>) {
    if let Some(value) = value {
        lines.push(format!("{name}: {value}"));
    }
}

fn reference(item: &ItemRef) -> String {
    let task = item
        .task
        .as_deref()
        .map(|task| {
            format!(
                " ({task}, {})",
                item.task_state.as_deref().unwrap_or("unknown")
            )
        })
        .unwrap_or_default();
    format!("#{} [{}] {}{task}", item.id, item.status, item.text)
}

fn fields(view: &ItemView) -> Vec<String> {
    let mut lines = vec![
        format!("status: {}", view.status),
        format!("project: {}", view.project),
        format!("owner: {}", view.owner),
        format!("kind: {}", view.kind),
    ];
    field(&mut lines, "section", view.section.as_deref());
    field(&mut lines, "blocked reason", view.blocked_reason.as_deref());
    field(&mut lines, "blocked note", view.blocked_note.as_deref());
    field(&mut lines, "not before", view.not_before.as_deref());
    field(&mut lines, "due", view.due.as_deref());
    field(&mut lines, "done on", view.done_on.as_deref());
    field(&mut lines, "done note", view.done_note.as_deref());
    field(&mut lines, "task kind", view.task_kind.as_deref());
    field(&mut lines, "model", view.model.as_deref());
    if let Some(review) = view.review {
        lines.push(format!("review: {review}"));
    }
    if view.respawns > 0 {
        lines.push(format!("respawns: {}", view.respawns));
    }
    field(&mut lines, "live task", view.task.as_deref());
    if let Some(parent) = view.parent_id {
        lines.push(format!("epic: #{parent}"));
    }
    field(&mut lines, "notes", view.notes.as_deref());
    lines
}

fn findings(counts: &BTreeMap<String, u32>) -> String {
    if counts.is_empty() {
        return "none".to_owned();
    }
    counts
        .iter()
        .map(|(resolution, count)| format!("{count} {resolution}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn trimmed(body: &str) -> Vec<&str> {
    body.lines().take(RECAP_LINES).collect()
}

fn review_lines(view: &ItemView) -> Vec<String> {
    view.reviews
        .iter()
        .map(|review| {
            format!(
                "#{} {} state={}{} round={} level={} ({}) findings: {}",
                review.id,
                review.flow,
                review.state,
                review
                    .outcome
                    .as_deref()
                    .map_or_else(String::new, |outcome| format!(" outcome={outcome}")),
                review.round,
                review.level,
                review.task,
                findings(&review.findings)
            )
        })
        .collect()
}

/// The plain-text ticket page of `view`: sections Fields, Dependencies, Children, Tasks, Pull requests, Reviews, Asks, Recaps
/// and Reports, each printing `none` when empty.
#[must_use]
pub fn render(view: &ItemView) -> String {
    let mut text = format!("#{} {}\n", view.id, view.text);
    section(&mut text, "Fields", &fields(view));
    let mut deps: Vec<String> = view
        .deps
        .iter()
        .map(|dep| format!("waits for {}", reference(dep)))
        .collect();
    deps.extend(
        view.dependents
            .iter()
            .map(|dep| format!("blocks {}", reference(dep))),
    );
    section(&mut text, "Dependencies", &deps);
    let children: Vec<String> = view.children.iter().map(reference).collect();
    section(&mut text, "Children", &children);
    let tasks: Vec<String> = view
        .tasks
        .iter()
        .map(|task| {
            format!(
                "{} role={} state={} model={}{} linked {}",
                task.name,
                task.role,
                task.state,
                task.model,
                if task.is_live { " live" } else { "" },
                task.linked_at
            )
        })
        .collect();
    section(&mut text, "Tasks", &tasks);
    let prs: Vec<String> = view
        .prs
        .iter()
        .map(|pr| {
            format!(
                "{}#{} {} ({}) {}{}",
                pr.repo,
                pr.number,
                pr.state,
                pr.task,
                pr.url,
                pr_facts_text(pr)
            )
        })
        .collect();
    section(&mut text, "Pull requests", &prs);
    let reviews = review_lines(view);
    section(&mut text, "Reviews", &reviews);
    let asks: Vec<String> = view
        .asks
        .iter()
        .map(|ask| {
            format!(
                "#{} [{}] {} -> {}",
                ask.id,
                ask.state,
                ask.question,
                ask.answer.as_deref().unwrap_or("unanswered")
            )
        })
        .collect();
    section(&mut text, "Asks", &asks);
    let _ = writeln!(text, "\nRecaps");
    if view.recaps.is_empty() {
        text.push_str("  none\n");
    }
    for recap in &view.recaps {
        let _ = writeln!(
            text,
            "  {} ({}, {})",
            recap.task, recap.kind, recap.created_at
        );
        for line in trimmed(&recap.body) {
            let _ = writeln!(text, "    {line}");
        }
        if recap.body.lines().count() > RECAP_LINES {
            text.push_str("    ...\n");
        }
    }
    let reports: Vec<String> = view
        .reports
        .iter()
        .map(|report| {
            format!(
                "{} {} [{}] {}",
                report.at,
                report.task,
                report.status.as_deref().unwrap_or("-"),
                report.summary.as_deref().unwrap_or("")
            )
        })
        .collect();
    section(&mut text, "Reports", &reports);
    text.push_str(&render_outputs(&view.outputs));
    text
}

fn output_line(output: &ItemOutput, item: bool) -> String {
    let at = output
        .path
        .as_deref()
        .or(output.url.as_deref())
        .map(|place| format!(" -> {place}"))
        .unwrap_or_default();
    let by = output.task.as_deref().unwrap_or(&output.created_by);
    let on = if item {
        format!("#{} ", output.item_id)
    } else {
        String::new()
    };
    let gone = if output.missing == Some(true) {
        " [missing]"
    } else {
        ""
    };
    let size = if output.body.is_empty() {
        String::new()
    } else {
        format!(" ({} lines)", output.body.lines().count())
    };
    format!(
        "{on}{} [{}] {}{size}{at}{gone} by {by}, {}",
        output.id, output.kind, output.title, output.created_at
    )
}

/// The sections Outputs and Replaced outputs, and for an epic Children's outputs, each printing `none` when empty.
#[must_use]
pub fn render_outputs(outputs: &ItemOutputs) -> String {
    let mut text = String::new();
    let current: Vec<String> = outputs
        .current
        .iter()
        .map(|output| output_line(output, false))
        .collect();
    section(&mut text, "Outputs", &current);
    let history: Vec<String> = outputs
        .history
        .iter()
        .map(|output| {
            let by = output
                .superseded_by
                .map(|id| format!(" (replaced by {id})"))
                .unwrap_or_default();
            format!("{}{by}", output_line(output, false))
        })
        .collect();
    section(&mut text, "Replaced outputs", &history);
    if !outputs.children.is_empty() {
        let children: Vec<String> = outputs
            .children
            .iter()
            .map(|output| output_line(output, true))
            .collect();
        section(&mut text, "Children's outputs", &children);
    }
    text
}

fn pr_facts_text(pr: &headwork_store::ItemPr) -> String {
    let mut text = String::new();
    if let Some(title) = &pr.title {
        let _ = write!(text, " \"{title}\"");
    }
    if let Some(checks) = pr.checks_state {
        let _ = write!(text, " checks {checks}");
    }
    if let Some(review) = pr.review_state {
        let _ = write!(text, " review {review}");
    }
    if let Some(mergeable) = pr.mergeable {
        let _ = write!(text, " {mergeable}");
    }
    text
}

#[cfg(test)]
mod tests {
    use headwork_core::{ChecksState, Mergeable, ReviewDecision};
    use headwork_store::ItemPr;

    fn pr() -> ItemPr {
        ItemPr {
            task: "headwork-x".to_owned(),
            repo: "o/r".to_owned(),
            number: 7,
            url: "https://github.com/o/r/pull/7".to_owned(),
            state: "open".to_owned(),
            checked_at: None,
            title: None,
            branch: None,
            head_sha: None,
            checks_state: None,
            checks_url: None,
            review_state: None,
            mergeable: None,
            merged_at: None,
        }
    }

    #[test]
    fn a_pull_request_line_shows_what_the_tick_stored_and_nothing_before_it_looked() {
        assert_eq!(super::pr_facts_text(&pr()), "");
        let looked = ItemPr {
            title: Some("Fix it".to_owned()),
            checks_state: Some(ChecksState::Failing),
            review_state: Some(ReviewDecision::ChangesRequested),
            mergeable: Some(Mergeable::Conflicting),
            ..pr()
        };
        assert_eq!(
            super::pr_facts_text(&looked),
            " \"Fix it\" checks failing review changes_requested conflicting"
        );
    }
}
