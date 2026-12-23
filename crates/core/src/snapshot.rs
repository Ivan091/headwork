//! The Markdown snapshot of the board and the backlog (`headwork snapshot`, `docs/internals.md`, "The snapshot").
//!
//! [`render`] is pure: it turns the typed facts of a [`SnapshotInput`] into one shareable file. The input holds no token,
//! no full brief and no recap, so the file never can.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::digest::age;

/// How many days back the "Recently done or cancelled" section looks.
pub const RECENT_DAYS: u32 = 14;

/// The states the board section lists, in this order; a state not named here follows them, then `closed`.
const STATE_ORDER: [&str; 6] = [
    "working",
    "waiting",
    "in_review",
    "queued",
    "closing",
    "parked",
];

/// The statuses the backlog section lists, in this order.
const STATUS_ORDER: [&str; 3] = ["in_progress", "blocked", "backlog"];

/// An ask that waits on the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskLine {
    /// The ask's id.
    pub id: i64,
    /// The task's name; none for an ask without a task.
    pub task: Option<String>,
    /// The question.
    pub question: String,
    /// The options, in order.
    pub options: Vec<String>,
}

/// A task whose pull requests wait for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingPr {
    /// The task's name.
    pub task: String,
    /// Its open pull requests.
    pub urls: Vec<String>,
}

/// One task on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLine {
    /// `<project>-<slug>`.
    pub name: String,
    /// The project.
    pub project: String,
    /// The lead's name when this task is a part of one.
    pub lead: Option<String>,
    /// The backlog item it works on.
    pub item: Option<i64>,
    /// The task kind.
    pub kind: String,
    /// The lifecycle state.
    pub state: String,
    /// The model.
    pub model: String,
    /// The effort as shown.
    pub effort: String,
    /// Where its session runs and whether it lives, in words; none without a session.
    pub session: Option<String>,
    /// Its pull requests, each with its checks.
    pub prs: Vec<String>,
    /// Its open review, in words.
    pub review: Option<String>,
    /// Seconds since it last changed.
    pub age_s: u64,
}

/// A planned task's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanLine {
    /// The task kind.
    pub kind: Option<String>,
    /// The model.
    pub model: Option<String>,
    /// The review level.
    pub review: Option<String>,
    /// The merge mode.
    pub merge: Option<String>,
    /// The close mode.
    pub close: Option<String>,
    /// The effort.
    pub effort: Option<String>,
    /// Whether the task adds a store migration.
    pub migration: Option<bool>,
    /// The scene.
    pub scene: Option<String>,
    /// Whether the task is a standing session.
    pub keep: bool,
    /// The brief's goal line, never the brief.
    pub goal: Option<String>,
}

impl PlanLine {
    fn facts(&self) -> Vec<String> {
        let mut facts = Vec::new();
        for (label, value) in [
            ("kind", &self.kind),
            ("model", &self.model),
            ("review", &self.review),
            ("merge", &self.merge),
            ("close", &self.close),
            ("effort", &self.effort),
            ("scene", &self.scene),
        ] {
            if let Some(value) = value {
                facts.push(format!("{label} {value}"));
            }
        }
        if let Some(migration) = self.migration {
            facts.push(format!(
                "migration {}",
                if migration { "yes" } else { "no" }
            ));
        }
        if self.keep {
            facts.push("keep yes".to_owned());
        }
        facts
    }
}

/// One backlog item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemLine {
    /// The id.
    pub id: i64,
    /// Whether it is an epic.
    pub epic: bool,
    /// The epic it belongs to.
    pub parent: Option<i64>,
    /// The short title.
    pub title: String,
    /// The project.
    pub project: String,
    /// The section under the project.
    pub section: Option<String>,
    /// `backlog`, `in_progress`, `blocked`, `done` or `cancelled`.
    pub status: String,
    /// `user` or `agent`.
    pub owner: String,
    /// The first day it may start.
    pub not_before: Option<String>,
    /// The day it is due.
    pub due: Option<String>,
    /// The ids it depends on.
    pub deps: Vec<i64>,
    /// Why it is blocked, with the note.
    pub blocked: Option<String>,
    /// Whether the user said go.
    pub go: bool,
    /// The task linked to it, with its state.
    pub task: Option<String>,
    /// The day it was done or cancelled.
    pub finished: Option<String>,
    /// What was said when it was done or cancelled.
    pub finished_note: Option<String>,
    /// Its plan; filled for open items.
    pub plan: Option<PlanLine>,
}

/// Everything a snapshot shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInput {
    /// When it was taken, local time.
    pub generated_at: String,
    /// The headwork version.
    pub version: String,
    /// The machine mode.
    pub machine: String,
    /// The dispatch pause line, when dispatch is paused.
    pub dispatch: Option<String>,
    /// Tasks whose sessions work.
    pub live_workers: u32,
    /// Tasks whose sessions wait on the user.
    pub waiting_workers: u32,
    /// The gates line, when a gate is busy.
    pub gates: Option<String>,
    /// How many tick findings stand.
    pub open_findings: usize,
    /// The digest as text.
    pub digest: String,
    /// The asks that wait on the user.
    pub asks: Vec<AskLine>,
    /// The pull requests that wait on the user.
    pub waiting_prs: Vec<WaitingPr>,
    /// Whether closed tasks are on the board.
    pub all: bool,
    /// The tasks, by project and queue order.
    pub tasks: Vec<TaskLine>,
    /// Every backlog item that is not finished.
    pub items: Vec<ItemLine>,
    /// How many children each epic has and how many of them are done, by epic id.
    pub epic_counts: BTreeMap<i64, (usize, usize)>,
    /// The items finished in the last [`RECENT_DAYS`] days, newest first.
    pub recent: Vec<ItemLine>,
}

/// The snapshot as Markdown.
#[must_use]
pub fn render(input: &SnapshotInput) -> String {
    let mut text = String::new();
    header(&mut text, input);
    needs_you(&mut text, input);
    board(&mut text, input);
    backlog(&mut text, input);
    recent(&mut text, input);
    text
}

fn header(text: &mut String, input: &SnapshotInput) {
    let _ = writeln!(text, "# headwork snapshot\n");
    let _ = writeln!(text, "- generated: {}", input.generated_at);
    let _ = writeln!(text, "- headwork: {}", input.version);
    let _ = writeln!(text, "- machine: {}", input.machine);
    if let Some(dispatch) = &input.dispatch {
        let _ = writeln!(text, "- dispatch: {dispatch}");
    }
    let _ = writeln!(
        text,
        "- workers: {} live, {} waiting",
        input.live_workers, input.waiting_workers
    );
    if let Some(gates) = &input.gates {
        let _ = writeln!(text, "- gates: {gates}");
    }
    let _ = writeln!(text, "- open findings: {}", input.open_findings);
    text.push('\n');
}

fn needs_you(text: &mut String, input: &SnapshotInput) {
    let _ = writeln!(text, "## Needs you\n");
    if input.digest.trim().is_empty() && input.asks.is_empty() && input.waiting_prs.is_empty() {
        let _ = writeln!(text, "Nothing waits on you.\n");
        return;
    }
    if !input.digest.trim().is_empty() {
        for line in input.digest.lines() {
            let _ = writeln!(text, "{line}");
        }
        text.push('\n');
    }
    if !input.asks.is_empty() {
        let _ = writeln!(text, "Open asks:\n");
        for ask in &input.asks {
            let _ = writeln!(
                text,
                "- ask {} ({}): {}",
                ask.id,
                ask.task.as_deref().unwrap_or("headwork"),
                ask.question
            );
            for (at, option) in ask.options.iter().enumerate() {
                let _ = writeln!(text, "  {}. {option}", at + 1);
            }
        }
        text.push('\n');
    }
    if !input.waiting_prs.is_empty() {
        let _ = writeln!(text, "Pull requests waiting:\n");
        for waiting in &input.waiting_prs {
            let _ = writeln!(text, "- {}: {}", waiting.task, waiting.urls.join(", "));
        }
        text.push('\n');
    }
}

fn state_rank(state: &str) -> usize {
    STATE_ORDER
        .iter()
        .position(|known| *known == state)
        .unwrap_or_else(|| STATE_ORDER.len() + usize::from(state == "closed"))
}

fn board(text: &mut String, input: &SnapshotInput) {
    let _ = writeln!(text, "## Board\n");
    let mut states: Vec<&str> = input
        .tasks
        .iter()
        .filter(|task| !has_lead(input, task))
        .map(|task| task.state.as_str())
        .collect();
    states.sort_by_key(|state| (state_rank(state), *state));
    states.dedup();
    if states.is_empty() {
        let _ = writeln!(text, "No tasks.\n");
        return;
    }
    for state in states {
        let _ = writeln!(text, "### {state}\n");
        let tops = input
            .tasks
            .iter()
            .filter(|task| task.state == state && !has_lead(input, task));
        for task in tops {
            let _ = writeln!(text, "- {}", task_line(task));
            for part in input
                .tasks
                .iter()
                .filter(|part| part.lead.as_deref() == Some(task.name.as_str()))
            {
                let _ = writeln!(text, "  - {}", task_line(part));
            }
        }
        text.push('\n');
    }
}

fn has_lead(input: &SnapshotInput, task: &TaskLine) -> bool {
    task.lead
        .as_deref()
        .is_some_and(|lead| input.tasks.iter().any(|other| other.name == lead))
}

fn task_line(task: &TaskLine) -> String {
    let mut facts = vec![task.project.clone()];
    if let Some(item) = task.item {
        facts.push(format!("#{item}"));
    }
    facts.push(task.kind.clone());
    facts.push(format!("{} {}", task.model, task.effort));
    if let Some(session) = &task.session {
        facts.push(session.clone());
    }
    facts.extend(task.prs.iter().cloned());
    if let Some(review) = &task.review {
        facts.push(review.clone());
    }
    facts.push(format!("age {}", age(task.age_s)));
    format!("**{}** ({})", task.name, facts.join(", "))
}

fn backlog(text: &mut String, input: &SnapshotInput) {
    let _ = writeln!(text, "## Backlog\n");
    let mut projects: Vec<&str> = input
        .items
        .iter()
        .map(|item| item.project.as_str())
        .collect();
    projects.sort_unstable();
    projects.dedup();
    if projects.is_empty() {
        let _ = writeln!(text, "No open items.\n");
        return;
    }
    for project in projects {
        let _ = writeln!(text, "### {project}\n");
        for status in STATUS_ORDER {
            let tops: Vec<&ItemLine> = input
                .items
                .iter()
                .filter(|item| {
                    item.project == project
                        && item.status == status
                        && item
                            .parent
                            .is_none_or(|parent| !input.items.iter().any(|p| p.id == parent))
                })
                .collect();
            if tops.is_empty() {
                continue;
            }
            let _ = writeln!(text, "#### {status}\n");
            for item in tops {
                item_entry(text, input, item, 0);
            }
            text.push('\n');
        }
    }
}

fn item_entry(text: &mut String, input: &SnapshotInput, item: &ItemLine, depth: usize) {
    let pad = "  ".repeat(depth);
    let _ = writeln!(
        text,
        "{pad}- {}",
        item_line(item, input.epic_counts.get(&item.id))
    );
    if let Some(plan) = &item.plan {
        let facts = plan.facts();
        if !facts.is_empty() || plan.goal.is_some() {
            let _ = writeln!(text, "{pad}  <details><summary>plan</summary>");
            let _ = writeln!(text, "{pad}  ");
            if !facts.is_empty() {
                let _ = writeln!(text, "{pad}  {}", facts.join(", "));
            }
            if let Some(goal) = &plan.goal {
                let _ = writeln!(text, "{pad}  goal: {goal}");
            }
            let _ = writeln!(text, "{pad}  ");
            let _ = writeln!(text, "{pad}  </details>");
        }
    }
    for child in input
        .items
        .iter()
        .filter(|child| child.parent == Some(item.id))
    {
        item_entry(text, input, child, depth + 1);
    }
}

fn item_line(item: &ItemLine, counts: Option<&(usize, usize)>) -> String {
    let mut facts = vec![item.owner.clone()];
    if let Some(section) = &item.section {
        facts.push(format!("section {section}"));
    }
    if item.epic {
        let (total, done) = counts.map_or((0, 0), |&(total, done)| (total, done));
        facts.push(format!("epic, {done}/{total} done"));
    }
    if !item.deps.is_empty() {
        let ids: Vec<String> = item.deps.iter().map(|id| format!("#{id}")).collect();
        facts.push(format!("after {}", ids.join(", ")));
    }
    if let Some(date) = &item.not_before {
        facts.push(format!("not before {date}"));
    }
    if let Some(date) = &item.due {
        facts.push(format!("due {date}"));
    }
    if let Some(blocked) = &item.blocked {
        facts.push(format!("blocked: {blocked}"));
    }
    if item.go {
        facts.push("go".to_owned());
    }
    if let Some(task) = &item.task {
        facts.push(format!("task {task}"));
    }
    format!("**#{}** {} ({})", item.id, item.title, facts.join(", "))
}

fn recent(text: &mut String, input: &SnapshotInput) {
    let _ = writeln!(
        text,
        "## Recently done or cancelled (last {RECENT_DAYS} days)\n"
    );
    if input.recent.is_empty() {
        let _ = writeln!(text, "Nothing finished lately.");
        return;
    }
    for item in &input.recent {
        let mut facts = vec![item.status.clone(), item.project.clone()];
        if let Some(date) = &item.finished {
            facts.push(date.clone());
        }
        if let Some(note) = &item.finished_note {
            facts.push(note.clone());
        }
        let _ = writeln!(
            text,
            "- **#{}** {} ({})",
            item.id,
            item.title,
            facts.join(", ")
        );
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn task(name: &str, state: &str, lead: Option<&str>) -> TaskLine {
        TaskLine {
            name: name.to_owned(),
            project: "headwork".to_owned(),
            lead: lead.map(str::to_owned),
            item: Some(7),
            kind: "code".to_owned(),
            state: state.to_owned(),
            model: "sonnet".to_owned(),
            effort: "medium".to_owned(),
            session: Some("pane 3, alive".to_owned()),
            prs: vec!["https://github.com/o/r/pull/1 (checks passing)".to_owned()],
            review: Some("review standard, 2 findings".to_owned()),
            age_s: 7200,
        }
    }

    fn item(id: i64, status: &str) -> ItemLine {
        ItemLine {
            id,
            epic: false,
            parent: None,
            title: format!("item {id}"),
            project: "headwork".to_owned(),
            section: None,
            status: status.to_owned(),
            owner: "agent".to_owned(),
            not_before: None,
            due: None,
            deps: Vec::new(),
            blocked: None,
            go: false,
            task: None,
            finished: None,
            finished_note: None,
            plan: None,
        }
    }

    fn input() -> SnapshotInput {
        let mut epic = item(10, "in_progress");
        epic.epic = true;
        let mut child = item(11, "backlog");
        child.parent = Some(10);
        child.deps = vec![5, 6];
        child.plan = Some(PlanLine {
            kind: Some("code".to_owned()),
            model: Some("sonnet".to_owned()),
            migration: Some(false),
            goal: Some("add the snapshot".to_owned()),
            ..PlanLine::default()
        });
        let mut blocked = item(12, "blocked");
        blocked.blocked = Some("decision: pick a name".to_owned());
        blocked.not_before = Some("2026-12-20".to_owned());
        blocked.due = Some("2026-12-31".to_owned());
        blocked.go = true;
        let mut done = item(3, "done");
        done.finished = Some("2026-12-08".to_owned());
        done.finished_note = Some("shipped".to_owned());
        SnapshotInput {
            generated_at: "2026-12-09 10:00:00".to_owned(),
            version: "1.2.3".to_owned(),
            machine: "normal".to_owned(),
            dispatch: None,
            live_workers: 2,
            waiting_workers: 1,
            gates: Some("cpu 1/3".to_owned()),
            open_findings: 2,
            digest: "Needs you\n- backlog #4: thing\n".to_owned(),
            asks: vec![AskLine {
                id: 9,
                task: Some("headwork-a".to_owned()),
                question: "merge it?".to_owned(),
                options: vec!["yes".to_owned(), "no".to_owned()],
            }],
            waiting_prs: vec![WaitingPr {
                task: "headwork-b".to_owned(),
                urls: vec!["https://github.com/o/r/pull/2".to_owned()],
            }],
            all: false,
            tasks: vec![
                task("headwork-a", "working", None),
                task("headwork-a-part", "working", Some("headwork-a")),
                task("headwork-q", "queued", None),
            ],
            items: vec![epic, child, blocked],
            epic_counts: BTreeMap::from([(10, (3, 1))]),
            recent: vec![done],
        }
    }

    #[test]
    fn the_header_names_the_machine_and_the_workers() {
        let text = render(&input());
        assert!(text.contains("- workers: 2 live, 1 waiting"), "{text}");
        assert!(text.contains("- gates: cpu 1/3"), "{text}");
        assert!(text.contains("- open findings: 2"), "{text}");
        assert!(text.contains("- machine: normal"), "{text}");
    }

    #[test]
    fn needs_you_lists_the_digest_asks_with_options_and_waiting_prs() {
        let text = render(&input());
        assert!(text.contains("- backlog #4: thing"), "{text}");
        assert!(
            text.contains("- ask 9 (headwork-a): merge it?\n  1. yes\n  2. no"),
            "{text}"
        );
        assert!(
            text.contains("- headwork-b: https://github.com/o/r/pull/2"),
            "{text}"
        );
    }

    #[test]
    fn tasks_group_by_state_with_parts_under_their_lead() {
        let text = render(&input());
        let working = text.find("### working").unwrap();
        let queued = text.find("### queued").unwrap();
        assert!(working < queued, "{text}");
        let lead = text.find("- **headwork-a** (").unwrap();
        let part = text.find("  - **headwork-a-part** (").unwrap();
        assert!(lead < part && part < queued, "{text}");
        assert!(
            text.contains(concat!(
                "headwork, #7, code, sonnet medium, pane 3, alive, https://github.com/o/r/pull/1 (checks passing), ",
                "review standard, 2 findings, age 2h"
            )),
            "{text}"
        );
    }

    #[test]
    fn epics_show_their_children_indented_with_a_done_count() {
        let text = render(&input());
        assert!(
            text.contains("- **#10** item 10 (agent, epic, 1/3 done)"),
            "{text}"
        );
        assert!(
            text.contains("\n  - **#11** item 11 (agent, after #5, #6)"),
            "{text}"
        );
    }

    #[test]
    fn a_blocked_item_shows_its_reason_dates_and_go() {
        let text = render(&input());
        assert!(
            text.contains(
                "**#12** item 12 (agent, not before 2026-12-20, due 2026-12-31, blocked: decision: pick a name, go)"
            ),
            "{text}"
        );
        assert!(
            text.find("#### in_progress").unwrap() < text.find("#### blocked").unwrap(),
            "{text}"
        );
    }

    #[test]
    fn plan_fields_and_the_goal_line_sit_in_a_details_block() {
        let text = render(&input());
        assert!(text.contains("<details><summary>plan</summary>"), "{text}");
        assert!(
            text.contains("kind code, model sonnet, migration no"),
            "{text}"
        );
        assert!(text.contains("goal: add the snapshot"), "{text}");
        assert!(text.contains("</details>"), "{text}");
    }

    #[test]
    fn recently_finished_items_close_the_file() {
        let text = render(&input());
        let recent = text.find("## Recently done or cancelled").unwrap();
        let line = text
            .find("**#3** item 3 (done, headwork, 2026-12-08, shipped)")
            .unwrap();
        assert!(recent < line, "{text}");
    }

    #[test]
    fn an_empty_input_still_renders_every_section() {
        let mut empty = input();
        empty.digest.clear();
        empty.asks.clear();
        empty.waiting_prs.clear();
        empty.tasks.clear();
        empty.items.clear();
        empty.recent.clear();
        let text = render(&empty);
        for part in [
            "Nothing waits on you.",
            "No tasks.",
            "No open items.",
            "Nothing finished lately.",
        ] {
            assert!(text.contains(part), "{part} missing in {text}");
        }
    }
}
