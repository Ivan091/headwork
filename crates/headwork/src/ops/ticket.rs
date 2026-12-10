//! The ticket page as text: one backlog item with its fields, links, tasks and what those tasks left behind
//! (`docs/backlog.md`, section "Tickets").

use std::collections::BTreeMap;
use std::fmt::Write as _;

use headwork_core::backlog::{OutputKind, is_file_kind};
use headwork_core::update::parse_utc;
use headwork_store::{ItemOutput, ItemOutputs, ItemRef, ItemReport, ItemView};

const RECAP_LINES: usize = 10;

/// How far apart a recap and a report of the same task may be, in milliseconds, to show as one Activity entry. The same
/// 600 seconds as `entriesOf` in `dash/ticket.js`; change them together.
const MERGE_WINDOW_MS: u64 = 600_000;

const HIDDEN_KINDS: [&str; 2] = ["decision", "review_summary"];

fn section(text: &mut String, title: &str, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(
        text,
        "
{title}"
    );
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
    if view.integration {
        lines.push("branch: integration branch".to_owned());
    }
    field(&mut lines, "section", view.section.as_deref());
    field(&mut lines, "blocked reason", view.blocked_reason.as_deref());
    field(&mut lines, "blocked note", view.blocked_note.as_deref());
    field(&mut lines, "not before", view.not_before.as_deref());
    field(&mut lines, "due", view.due.as_deref());
    field(&mut lines, "done on", view.done_on.as_deref());
    field(&mut lines, "done note", view.done_note.as_deref());
    if view.unread > 0 {
        lines.push(format!("unread results: {}", view.unread));
    }
    field(
        &mut lines,
        "results read at",
        view.results_read_at.as_deref(),
    );
    field(&mut lines, "task kind", view.task_kind.as_deref());
    field(&mut lines, "model", view.model.as_deref());
    if let Some(review) = view.review {
        lines.push(format!("review: {review}"));
    }
    if view.respawns > 0 {
        lines.push(format!("respawns: {}", view.respawns));
    }
    field(
        &mut lines,
        "skipped by its epic's runner",
        view.stalled.as_deref(),
    );
    for command in &view.allow_ask {
        lines.push(format!("allowed command: {command}"));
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

/// The dashboard a ticket page points at: the loopback port `headwork dash` serves on (`[dash] port`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewer {
    /// The port.
    pub port: u16,
}

impl Viewer {
    fn base(self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn panel(self, item: i64) -> String {
        format!("{}/#item={item}", self.base())
    }

    fn output_url(self, output: &ItemOutput) -> Option<String> {
        let kind = output.kind.parse::<OutputKind>().ok()?;
        let route = if is_file_kind(kind) { "file" } else { "view" };
        Some(format!(
            "{}/api/items/{}/outputs/{}/{route}",
            self.base(),
            output.item_id,
            output.id
        ))
    }
}

fn millis(stamp: &str) -> u64 {
    parse_utc(stamp).unwrap_or(0)
}

fn recap_lines(body: &str) -> String {
    let mut text = String::new();
    for line in trimmed(body) {
        let _ = write!(text, "\n    {line}");
    }
    if body.lines().count() > RECAP_LINES {
        text.push_str("\n    ...");
    }
    text
}

fn report_line(report: &ItemReport) -> String {
    format!(
        "[{}] {}",
        report.status.as_deref().unwrap_or("-"),
        report.summary.as_deref().unwrap_or("")
    )
}

/// The Activity entries of `view`, newest first, as the dashboard's `entriesOf` in `dash/ticket.js` builds them: an ask at
/// its answer time, a review at its finish time, a recap merged with the first unused report of the same task within
/// [`MERGE_WINDOW_MS`], any other report alone.
fn activity(view: &ItemView) -> Vec<String> {
    let mut entries: Vec<(u64, String)> = Vec::new();
    for ask in &view.asks {
        let at = ask.answered_at.as_deref().unwrap_or(&ask.created_at);
        entries.push((
            millis(at),
            format!(
                "{at} ask #{} [{}] {} -> {}",
                ask.id,
                ask.state,
                ask.question,
                ask.answer.as_deref().unwrap_or("unanswered")
            ),
        ));
    }
    for (review, line) in view.reviews.iter().zip(review_lines(view)) {
        let at = review
            .finished_at
            .as_deref()
            .unwrap_or(&review.requested_at);
        entries.push((millis(at), format!("{at} review {line}")));
    }
    let mut used = vec![false; view.reports.len()];
    for recap in &view.recaps {
        let near = view.reports.iter().enumerate().find(|(index, report)| {
            !used[*index]
                && report.task == recap.task
                && millis(&report.at).abs_diff(millis(&recap.created_at)) <= MERGE_WINDOW_MS
        });
        let mut text = format!("{} recap {} ({})", recap.created_at, recap.task, recap.kind);
        if let Some((index, report)) = near {
            used[index] = true;
            let _ = write!(text, " {} {}", report.at, report_line(report));
        }
        text.push_str(&recap_lines(&recap.body));
        entries.push((millis(&recap.created_at), text));
    }
    for (report, _) in view.reports.iter().zip(&used).filter(|(_, taken)| !**taken) {
        entries.push((
            millis(&report.at),
            format!(
                "{} report {} {}",
                report.at,
                report.task,
                report_line(report)
            ),
        ));
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    entries.into_iter().map(|(_, text)| text).collect()
}

fn description(view: &ItemView) -> Vec<String> {
    let title = view.title.trim();
    let text = view.text.trim();
    if title.is_empty() || text == title {
        return Vec::new();
    }
    text.lines().map(str::to_owned).collect()
}

/// The plain-text ticket page of `view`, following the dashboard's ticket panel (`docs/dashboard.md`, section 7e).
///
/// The first line is `#id title` (the text when there is no title). Fields always prints; Description, Dependencies,
/// Children, Tasks, Pull requests, Activity (asks, reviews, recaps and reports in one list, newest first), and the output
/// sections print only when they have lines. The page ends with the panel's link on `viewer`.
#[must_use]
pub fn render(view: &ItemView, viewer: Viewer) -> String {
    let head = if view.title.trim().is_empty() {
        &view.text
    } else {
        &view.title
    };
    let mut text = format!("#{} {head}\n", view.id);
    section(&mut text, "Fields", &fields(view));
    section(&mut text, "Description", &description(view));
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
    let frontier: Vec<String> = view
        .frontier
        .iter()
        .map(|dep| {
            let action = dep
                .action
                .map(|action| format!(" -> {}", action.verb()))
                .unwrap_or_default();
            let skip = dep
                .skip
                .as_deref()
                .map(|skip| format!(" ({skip})"))
                .unwrap_or_default();
            format!(
                "{} <{}>{action}{skip}",
                reference(dep),
                dep.label.as_deref().unwrap_or("")
            )
        })
        .collect();
    section(&mut text, "Ready to start", &frontier);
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
    let comments: Vec<String> = view
        .comments
        .iter()
        .map(|comment| {
            let place = match (&comment.path, comment.line) {
                (Some(path), Some(line)) => format!(" {path}:{line}"),
                (Some(path), None) => format!(" {path}"),
                _ => String::new(),
            };
            let first = comment.body.lines().next().unwrap_or_default();
            format!(
                "#{} {} {}{} ({}): {first}",
                comment.pr_number, comment.state, comment.author, place, comment.kind
            )
        })
        .collect();
    section(&mut text, "PR comments", &comments);
    section(&mut text, "Activity", &activity(view));
    text.push_str(&render_outputs(&view.outputs, viewer));
    let _ = writeln!(text, "\npanel: {}", viewer.panel(view.id));
    text
}

fn output_line(output: &ItemOutput, item: bool, viewer: Viewer) -> String {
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
    let link = viewer
        .output_url(output)
        .map(|url| format!("\n    view: {url}"))
        .unwrap_or_default();
    format!(
        "{on}{} [{}] {}{size}{at}{gone} by {by}, {}{link}",
        output.id, output.kind, output.title, output.created_at
    )
}

fn shown(outputs: &[ItemOutput]) -> impl Iterator<Item = &ItemOutput> {
    outputs
        .iter()
        .filter(|output| !HIDDEN_KINDS.contains(&output.kind.as_str()))
}

/// The sections Reports, Replaced outputs and (for an epic) Children's outputs, each only when it has lines.
///
/// `decision` and `review_summary` outputs are left out, as in the panel: Activity already shows them. A text output gets
/// the `view:` URL of its viewer, a preview or render the URL of its `file` route.
#[must_use]
pub fn render_outputs(outputs: &ItemOutputs, viewer: Viewer) -> String {
    let mut text = String::new();
    let current: Vec<String> = shown(&outputs.current)
        .map(|output| output_line(output, false, viewer))
        .collect();
    section(&mut text, "Reports", &current);
    let history: Vec<String> = shown(&outputs.history)
        .map(|output| {
            let by = output
                .superseded_by
                .map(|id| format!(" (replaced by {id})"))
                .unwrap_or_default();
            format!("{}{by}", output_line(output, false, viewer))
        })
        .collect();
    section(&mut text, "Replaced outputs", &history);
    let children: Vec<String> = shown(&outputs.children)
        .map(|output| output_line(output, true, viewer))
        .collect();
    section(&mut text, "Children's outputs", &children);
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
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use headwork_core::{ChecksState, Mergeable, ReviewDecision};
    use headwork_store::{
        ItemAsk, ItemOutput, ItemOutputs, ItemPr, ItemRecap, ItemReport, ItemView,
    };

    use super::Viewer;

    const VIEWER: Viewer = Viewer { port: 8740 };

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

    fn recap(task: &str, at: &str) -> ItemRecap {
        ItemRecap {
            task: task.to_owned(),
            kind: "close".to_owned(),
            body: "all done".to_owned(),
            created_at: at.to_owned(),
        }
    }

    fn report(task: &str, at: &str) -> ItemReport {
        ItemReport {
            at: at.to_owned(),
            task: task.to_owned(),
            status: Some("done".to_owned()),
            summary: Some("shipped".to_owned()),
            pr: None,
            links: Vec::new(),
        }
    }

    fn output(id: i64, kind: &str) -> ItemOutput {
        ItemOutput {
            id,
            item_id: 5,
            task_id: None,
            task: None,
            kind: kind.to_owned(),
            title: format!("title {id}"),
            body: String::new(),
            url: None,
            path: None,
            meta: serde_json::Value::Null,
            created_by: "worker".to_owned(),
            created_at: "2026-12-01T10:00:00Z".to_owned(),
            superseded_by: None,
            missing: None,
        }
    }

    fn view() -> ItemView {
        ItemView {
            id: 5,
            project: "headwork".to_owned(),
            section: None,
            title: "Short title".to_owned(),
            text: "Short title".to_owned(),
            notes: None,
            added: None,
            status: "backlog".to_owned(),
            blocked_reason: None,
            blocked_note: None,
            owner: "agent".to_owned(),
            not_before: None,
            due: None,
            done_on: None,
            done_note: None,
            kind: "item".to_owned(),
            parent_id: None,
            brief: None,
            task_kind: None,
            model: None,
            review: None,
            respawns: 0,
            task_id: None,
            task: None,
            deps: Vec::new(),
            frontier: Vec::new(),
            dependents: Vec::new(),
            children: Vec::new(),
            tasks: Vec::new(),
            prs: Vec::new(),
            comments: Vec::new(),
            reviews: Vec::new(),
            asks: Vec::new(),
            recaps: Vec::new(),
            reports: Vec::new(),
            outputs: ItemOutputs::default(),
            results_read_at: None,
            integration: false,
            unread: 0,
            allow_ask: Vec::new(),
            stalled: None,
        }
    }

    fn ask(at: &str, answered: Option<&str>) -> ItemAsk {
        ItemAsk {
            id: 1,
            task: None,
            kind: "choice".to_owned(),
            topic: None,
            question: "Which?".to_owned(),
            options: serde_json::Value::Null,
            state: "answered".to_owned(),
            answer: answered.map(|_| "A".to_owned()),
            created_at: at.to_owned(),
            answered_at: answered.map(str::to_owned),
        }
    }

    fn lines(page: &str) -> Vec<&str> {
        page.lines().collect()
    }

    #[test]
    fn an_empty_ticket_prints_fields_and_the_panel_link_and_no_none() {
        let page = super::render(&view(), VIEWER);
        assert!(page.starts_with("#5 Short title\n"), "{page}");
        assert!(page.contains("\nFields\n"), "{page}");
        assert!(!page.contains("none"), "{page}");
        for heading in ["Description", "Activity", "Reports", "Tasks", "Children"] {
            assert!(!page.contains(heading), "{heading}: {page}");
        }
        assert!(
            page.ends_with("panel: http://127.0.0.1:8740/#item=5\n"),
            "{page}"
        );
    }

    #[test]
    fn the_header_uses_the_title_and_a_longer_text_becomes_the_description() {
        let mut item = view();
        item.text = "Short title\nwith the long story".to_owned();
        let page = super::render(&item, VIEWER);
        assert!(
            page.contains("\nDescription\n  Short title\n  with the long story\n"),
            "{page}"
        );
        item.title = String::new();
        let page = super::render(&item, VIEWER);
        assert!(
            page.starts_with("#5 Short title\nwith the long story\n"),
            "{page}"
        );
        assert!(!page.contains("Description"), "{page}");
    }

    #[test]
    fn a_recap_and_a_report_of_the_same_task_inside_the_window_are_one_entry() {
        let mut item = view();
        item.recaps
            .push(recap("headwork-x", "2026-12-01T10:00:00Z"));
        item.reports
            .push(report("headwork-x", "2026-12-01T10:09:59Z"));
        let page = super::render(&item, VIEWER);
        assert_eq!(page.matches("recap headwork-x").count(), 1, "{page}");
        assert!(page.contains("[done] shipped"), "{page}");
        assert!(!page.contains(" report headwork-x"), "{page}");
    }

    #[test]
    fn a_report_outside_the_window_or_of_another_task_keeps_its_own_entry() {
        let mut item = view();
        item.recaps
            .push(recap("headwork-x", "2026-12-01T10:00:00Z"));
        item.reports
            .push(report("headwork-x", "2026-12-01T10:10:01Z"));
        item.reports
            .push(report("headwork-y", "2026-12-01T10:00:30Z"));
        let page = super::render(&item, VIEWER);
        assert!(page.contains(" report headwork-x [done]"), "{page}");
        assert!(page.contains(" report headwork-y [done]"), "{page}");
        assert!(!page.contains("(close) 2026-12-01T10:10:01Z"), "{page}");
    }

    #[test]
    fn a_report_is_merged_into_one_recap_only() {
        let mut item = view();
        item.recaps
            .push(recap("headwork-x", "2026-12-01T10:00:00Z"));
        item.recaps
            .push(recap("headwork-x", "2026-12-01T10:01:00Z"));
        item.reports
            .push(report("headwork-x", "2026-12-01T10:00:30Z"));
        let page = super::render(&item, VIEWER);
        assert_eq!(page.matches("[done] shipped").count(), 1, "{page}");
    }

    #[test]
    fn activity_is_newest_first_across_asks_recaps_and_reports_by_parsed_time() {
        let mut item = view();
        item.asks.push(ask(
            "2026-12-01T08:00:00Z",
            Some("2026-12-01T12:00:00+02:00"),
        ));
        item.recaps
            .push(recap("headwork-x", "2026-12-01T09:30:00Z"));
        item.reports
            .push(report("headwork-z", "2026-12-01T11:00:00Z"));
        let page = super::render(&item, VIEWER);
        let ask_at = page.find("ask #1").unwrap();
        let report_at = page.find("report headwork-z").unwrap();
        let recap_at = page.find("recap headwork-x").unwrap();
        assert!(report_at < ask_at && ask_at < recap_at, "{page}");
        assert!(page.contains("Which? -> A"), "{page}");
    }

    #[test]
    fn long_recap_bodies_are_cut_to_ten_lines() {
        let mut item = view();
        let mut long = recap("headwork-x", "2026-12-01T10:00:00Z");
        long.body = (1..=12)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        item.recaps.push(long);
        let page = super::render(&item, VIEWER);
        assert!(
            page.contains("line 10") && !page.contains("line 11"),
            "{page}"
        );
        assert!(
            lines(&page).iter().any(|line| line.trim() == "..."),
            "{page}"
        );
    }

    #[test]
    fn decisions_and_review_summaries_are_not_listed_as_reports() {
        let mut item = view();
        for (id, kind) in [(1, "decision"), (2, "review_summary"), (3, "report")] {
            item.outputs.current.push(output(id, kind));
        }
        let page = super::render(&item, VIEWER);
        assert!(page.contains("\nReports\n"), "{page}");
        assert!(page.contains("3 [report]"), "{page}");
        assert!(
            !page.contains("[decision]") && !page.contains("[review_summary]"),
            "{page}"
        );
        let only_hidden = ItemOutputs {
            current: vec![output(1, "decision")],
            ..ItemOutputs::default()
        };
        assert_eq!(super::render_outputs(&only_hidden, VIEWER), "");
    }

    #[test]
    fn a_text_output_gets_its_view_url_and_a_file_output_its_file_url() {
        let outputs = ItemOutputs {
            current: vec![output(7, "plan"), output(8, "preview"), output(9, "render")],
            ..ItemOutputs::default()
        };
        let page = super::render_outputs(&outputs, VIEWER);
        assert!(
            page.contains("view: http://127.0.0.1:8740/api/items/5/outputs/7/view"),
            "{page}"
        );
        assert!(
            page.contains("view: http://127.0.0.1:8740/api/items/5/outputs/8/file"),
            "{page}"
        );
        assert!(
            page.contains("view: http://127.0.0.1:8740/api/items/5/outputs/9/file"),
            "{page}"
        );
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
