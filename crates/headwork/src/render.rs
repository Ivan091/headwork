//! Plain-text views of the board and the event log.

use std::collections::BTreeMap;
use std::fmt::Write;

use headwork::ops::clean::{BranchOutcome, CleanReport, GcOutcome, Outcome as CleanOutcome};
use headwork::ops::doctor::{DoctorReport, Status};
use headwork::ops::flows::{FlowReport, Origin as FlowOrigin};
use headwork::ops::install::InstallReport;
use headwork::ops::park::{ParkReport, RecapSource};
use headwork::ops::reap::{Outcome as ReapOutcome, ReapReport};
use headwork::ops::reload::{self, Freshness, SessionBuild};
use headwork::ops::restart::RestartReport;
use headwork::ops::resume::{ResumeReport, TaskOutcome};
use headwork::ops::schedule::{Change, ScheduleReport};
use headwork::ops::shadow::ShadowReport;
use headwork::ops::slashed;
use headwork::ops::spawn::{Outcome, Pumped};
use headwork::ops::status::StatusLine;
use headwork::ops::tick::TickReport;
use headwork::ops::usage::{StallReport, UsageReport, UsageRow};
use headwork_core::graph::Graph;
use headwork_core::kanban::{Kanban, is_standing, stage_name, stage_of, task_stage};
use headwork_core::leftover::Leftover;
use headwork_core::names::is_unsafe_char;
use headwork_core::reap::{Reason as ReapReason, Spare};
use headwork_core::stalls::stamp;
use headwork_core::usage::{UsageConfig, short_count};
use headwork_core::verdict::Deadline;
use headwork_core::{PlaceKind, TaskShape, UsageGroup};
use headwork_store::{AskRow, Board, BoardTask, EventRecord, ProjectRow};

/// `text` with characters that could change how the terminal shows it (control, bidirectional, zero-width) written as
/// escapes, so agent-written labels cannot move the cursor or reorder the line.
fn printable(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        if is_unsafe_char(character) {
            shown.extend(character.escape_unicode());
        } else {
            shown.push(character);
        }
    }
    shown
}

/// The agent graph as text: the instant, one line per node, then one line per edge,
/// then the events left out.
pub(crate) fn graph(graph: &Graph) -> String {
    let mut text = String::new();
    if let Some(at) = &graph.at {
        let _ = writeln!(text, "at {at}");
    }
    for node in &graph.nodes {
        let state = node
            .state()
            .map_or_else(String::new, |state| format!(" [{}]", state.as_str()));
        let _ = writeln!(
            text,
            "{} {}{state}  {}",
            node.kind().as_str(),
            printable(&node.label),
            node.id
        );
    }
    for edge in &graph.edges {
        let label = edge
            .label
            .as_deref()
            .map_or_else(String::new, |label| format!(" \"{}\"", printable(label)));
        let times = if edge.weight > 1 {
            format!(" x{}", edge.weight)
        } else {
            String::new()
        };
        let _ = writeln!(
            text,
            "{} -{}-> {}{times}{label}",
            edge.source,
            edge.kind.as_str(),
            edge.target
        );
    }
    for skipped in &graph.skipped {
        let _ = writeln!(text, "skipped {}", printable(skipped));
    }
    text
}

/// What a queue run did, one line per queued task.
#[must_use]
pub(crate) fn pumped(pumped: &[Pumped]) -> String {
    let mut text = String::new();
    for item in pumped {
        let _ = match &item.outcome {
            Outcome::Started { surface } => writeln!(text, "  {} started in {surface}", item.name),
            Outcome::Waiting { reason } => writeln!(text, "  {} waits: {reason}", item.name),
            Outcome::Failed { error } => writeln!(text, "  {} failed: {error}", item.name),
            Outcome::Errored { error, .. } => writeln!(text, "  {} errored: {error}", item.name),
        };
    }
    text
}

/// The board as text without the gates line.
#[cfg(test)]
#[must_use]
pub(crate) fn board(board: &Board, prices: &UsageConfig) -> String {
    board_with(board, prices, None, 0, &BTreeMap::new())
}

/// The board as text: a header line, the `Gates:` line when there is one, then each project with its tasks, sessions and
/// waiting asks, then the standing sessions under `Standing`.
#[must_use]
pub(crate) fn board_with(
    board: &Board,
    prices: &UsageConfig,
    gates: Option<&str>,
    leftovers: usize,
    stages: &BTreeMap<i64, &'static str>,
) -> String {
    let asks = board
        .tasks
        .iter()
        .map(|task| task.asks.len())
        .sum::<usize>()
        + board.other_asks.len();
    let idle = if board.waiting_workers == 0 {
        String::new()
    } else {
        format!(
            " (+{} waiting on the user, slot freed)",
            board.waiting_workers
        )
    };
    let slots = format!("{} live", board.live_workers);
    let mut text = format!(
        "machine {} · {slots}{idle} · {asks} {} waiting\n",
        board.machine,
        if asks == 1 { "ask" } else { "asks" },
    );
    if let Some(line) = board.dispatch.line() {
        let _ = writeln!(text, "{line}");
    }
    if let Some(gates) = gates {
        text.push_str(gates);
    }
    if leftovers > 0 {
        let _ = writeln!(
            text,
            "Remote Control leftovers: {leftovers} (headwork leftovers)"
        );
    }
    let width = board
        .tasks
        .iter()
        .map(|task| task.task.name.to_string().len())
        .max()
        .unwrap_or(0);
    for project in &board.projects {
        project_section(&mut text, board, project, width, prices, stages);
    }
    board_standing(&mut text, board);
    if !board.console.is_empty() || !board.desk.is_empty() {
        text.push_str("\nsessions without a task\n");
        for console in board.console.iter().chain(&board.desk) {
            let _ = writeln!(
                text,
                "  {}  {}  {}",
                console.rc_name,
                console.state,
                console.host_surface.as_deref().map_or_else(
                    || "in a terminal".to_owned(),
                    |surface| format!("surface {surface}")
                )
            );
        }
    }
    if !board.other_asks.is_empty() {
        text.push_str("\nasks without a task\n");
        for ask in &board.other_asks {
            ask_line(&mut text, ask);
        }
    }
    if !board.findings.is_empty() {
        text.push_str(
            "
tick findings that stand
",
        );
        for finding in &board.findings {
            let _ = writeln!(
                text,
                "  {} {} (open {}){}",
                finding.rule,
                finding.task.as_deref().unwrap_or("-"),
                headwork_core::digest::age(finding.open_s),
                finding
                    .why
                    .as_deref()
                    .map_or_else(String::new, |why| format!(": {why}"))
            );
        }
    }
    text
}

/// One project's header and tree, without its standing sessions.
fn project_section(
    text: &mut String,
    board: &Board,
    project: &ProjectRow,
    width: usize,
    prices: &UsageConfig,
    stages: &BTreeMap<i64, &'static str>,
) {
    let all: Vec<&BoardTask> = board
        .tasks
        .iter()
        .filter(|task| task.task.project() == &project.name)
        .collect();
    let tasks: Vec<&BoardTask> = all
        .iter()
        .copied()
        .filter(|task| !is_standing(task.task.keep, task.task.state))
        .collect();
    if !project.enabled && all.is_empty() {
        return;
    }
    let disabled = if project.enabled { "" } else { ", disabled" };
    let _ = write!(
        text,
        "\n{} ({}{disabled})\n",
        project.name, project.main_path
    );
    if tasks.is_empty() {
        text.push_str(if all.is_empty() {
            "  no tasks\n"
        } else {
            "  no other tasks\n"
        });
    }
    for (task, depth) in tree(&tasks) {
        task_line(text, task, width, depth, prices, stages);
    }
}

/// The standing sessions of the board, each with its own open pull request.
fn board_standing(text: &mut String, board: &Board) {
    let rows = board
        .tasks
        .iter()
        .filter(|task| is_standing(task.task.keep, task.task.state))
        .map(|entry| StandingRow {
            head: format!("{}  {}", entry.task.name, entry.task.state.as_str()),
            prs: entry
                .pr
                .iter()
                .filter(|pr| pr.state == "open")
                .map(|pr| pr.url.clone())
                .collect(),
            age_s: entry.age_s,
            asks: &entry.asks,
        });
    standing_group(text, rows);
}

struct StandingRow<'a> {
    head: String,
    prs: Vec<String>,
    age_s: u64,
    asks: &'a [AskRow],
}

/// Writes the `Standing` heading, one line per standing session and its waiting asks under it; nothing when there is none.
fn standing_group<'a>(text: &mut String, rows: impl Iterator<Item = StandingRow<'a>>) {
    let mut rows = rows.peekable();
    if rows.peek().is_none() {
        return;
    }
    text.push_str("\nStanding\n");
    for row in rows {
        let prs = if row.prs.is_empty() {
            "none".to_owned()
        } else {
            row.prs.join(" ")
        };
        let _ = writeln!(
            text,
            "  {}  PR {prs}  age {}",
            row.head,
            headwork_core::digest::age(row.age_s)
        );
        for ask in row.asks {
            ask_line(text, ask);
        }
    }
}

/// The stage name of each top-level task the kanban board places, by task id.
#[must_use]
pub(crate) fn stage_names(kanban: &Kanban) -> BTreeMap<i64, &'static str> {
    let mut names = BTreeMap::new();
    for column in &kanban.columns {
        for card in &column.cards {
            if let Some(task) = &card.task {
                names.insert(task.id, stage_name(stage_of(card)));
            }
        }
    }
    for task in &kanban.unlinked {
        names.insert(task.id, stage_name(task_stage(task)));
    }
    names
}

/// The columns as text: each name with its count, then its items (id, text, task) and the tasks no item links.
#[must_use]
pub(crate) fn items(kanban: &Kanban) -> String {
    let mut text = String::new();
    for column in &kanban.columns {
        let _ = writeln!(text, "{} ({})", stage_name(column.key), column.count);
        for card in &column.cards {
            let _ = write!(
                text,
                "  #{} {}",
                card.item.id,
                headwork_core::digest::shorten(&card.item.draft.text, 80)
            );
            if let Some(task) = &card.task {
                let _ = write!(
                    text,
                    " · task #{} {} {}",
                    task.id,
                    task.name,
                    task.state.as_str()
                );
            }
            if let Some(label) = &card.stage_label {
                let _ = write!(text, " · {label}");
            }
            text.push('\n');
        }
        if column.count > column.cards.len() {
            let _ = writeln!(text, "  … {} more", column.count - column.cards.len());
        }
    }
    if !kanban.unlinked.is_empty() {
        text.push_str("Tasks no item links\n");
        for task in &kanban.unlinked {
            let _ = writeln!(
                text,
                "  task #{} {} {} [{}]",
                task.id,
                task.name,
                task.state.as_str(),
                stage_name(task_stage(task))
            );
        }
    }
    text
}

/// The tasks of one project as a tree of depth one: each lead or plain task, then its parts indented under it. A part
/// whose lead is not listed (closed, while closed tasks are hidden) stays at the top and names its lead.
fn tree<'a>(tasks: &[&'a BoardTask]) -> Vec<(&'a BoardTask, usize)> {
    let listed = |id| tasks.iter().any(|task| task.task.id == id);
    let mut rows = Vec::with_capacity(tasks.len());
    for &task in tasks {
        if task.task.shape.parent().is_some_and(listed) {
            continue;
        }
        rows.push((task, 0));
        for &part in tasks {
            if part.task.shape.parent() == Some(task.task.id) {
                rows.push((part, 1));
            }
        }
    }
    rows
}

fn task_line(
    text: &mut String,
    task: &BoardTask,
    width: usize,
    depth: usize,
    prices: &UsageConfig,
    stages: &BTreeMap<i64, &'static str>,
) {
    let t = &task.task;
    let name = t.name.to_string();
    let (indent, width) = if depth == 0 {
        ("", width)
    } else {
        ("  └ ", width.saturating_sub(4))
    };
    let _ = write!(
        text,
        "  {indent}#{:<3} {name:<width$}  {:<11} {:<6} {:<6} {}",
        t.id.0,
        t.state.as_str(),
        t.model,
        t.effort_label(),
        t.kind
    );
    if let Some(stage) = stages.get(&t.id.0).filter(|_| depth == 0) {
        let _ = write!(text, " [{stage}]");
    }
    if t.in_main {
        text.push_str(" (main)");
    }
    if t.keep {
        text.push_str(" (keep)");
    }
    text.push_str(&headwork::ops::status::flag_tags(t));
    match t.shape {
        TaskShape::Lead => text.push_str(" (lead)"),
        TaskShape::Part { parent } if depth == 0 => {
            let _ = write!(text, " (part of #{})", parent.0);
        }
        TaskShape::Part { .. } | TaskShape::Plain => {}
    }
    if let Some(session) = &task.session {
        let _ = write!(text, " · session {}", session.state);
        if let Some(surface) = &session.host_surface {
            let _ = write!(text, " {surface}");
        }
        match (session.host_place, &session.host_pane) {
            (Some(PlaceKind::Pane), _)
                if t.shape == TaskShape::Lead && session.host_workspace.is_some() =>
            {
                let _ = write!(
                    text,
                    " in its own workspace {}",
                    session.host_workspace.as_deref().unwrap_or_default()
                );
            }
            (Some(PlaceKind::Pane), Some(pane)) => {
                let _ = write!(text, " in its own pane {pane}");
            }
            (Some(PlaceKind::Tab), Some(pane)) => {
                let _ = write!(text, " as a tab of {pane}");
            }
            (Some(PlaceKind::Tab), None) => text.push_str(" as a tab"),
            (Some(PlaceKind::Pane), None) | (None, _) => {}
        }
    }
    if let Some(pr) = &task.pr {
        let _ = write!(text, " · PR {} {}", pr.state, pr.url);
        if pr.state == "open" {
            if let Some(checks) = pr
                .checks
                .filter(|checks| *checks != headwork_core::ChecksState::None)
            {
                let _ = write!(text, " · checks {checks}");
            }
            if pr.mergeable == Some(headwork_core::Mergeable::Conflicting) {
                text.push_str(" · conflicts");
            }
        }
    }
    if let Some(comments) = comment_counts(task.pr_comments) {
        let _ = write!(text, " · PR comments {comments}");
    }
    if let Some(gone) = &task.dead_dependency {
        let _ = write!(
            text,
            " · waits on {gone}, which never merges: drop or re-point it"
        );
    }
    if task.tokens > 0 {
        let _ = write!(text, " · {} tokens", short_count(task.tokens));
        if let Some(estimate) = headwork::ops::status::estimate(prices, &task.models) {
            let _ = write!(text, " {estimate}");
        }
    }
    text.push('\n');
    if let Some(review) = &task.review {
        let _ = writeln!(text, "      {review}");
    }
    for ask in &task.asks {
        ask_line(text, ask);
    }
}

fn comment_counts(counts: headwork_store::CommentCounts) -> Option<String> {
    let parts: Vec<String> = [
        (counts.new, "new"),
        (counts.delivered, "delivered"),
        (counts.answered, "answered"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn ask_line(text: &mut String, ask: &AskRow) {
    let options: Vec<String> = ask
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| format!("[{} {option}]", index + 1))
        .collect();
    let _ = writeln!(
        text,
        "       ask {} {} {}: {} {}",
        ask.id.0,
        ask.kind,
        ask.state,
        ask.question,
        options.join(" ")
    );
}

/// The told line of a task, with the tokens it spent when there are any.
fn status_text(line: &StatusLine) -> String {
    if line.tokens == 0 {
        return line.line.clone();
    }
    let estimate = line
        .estimate
        .as_ref()
        .map_or_else(String::new, |estimate| format!(" {estimate}"));
    format!(
        "{} · {} tokens{estimate}",
        line.line,
        short_count(line.tokens)
    )
}

/// One line per top-level task, as `status` prints it, the standing sessions last under `Standing`.
#[must_use]
pub(crate) fn statuses(lines: &[StatusLine]) -> String {
    let mut text = String::new();
    for line in lines
        .iter()
        .filter(|line| !is_standing(line.keep, line.state))
    {
        let _ = writeln!(text, "{}", status_text(line));
    }
    standing_group(
        &mut text,
        lines
            .iter()
            .filter(|line| is_standing(line.keep, line.state))
            .map(|line| StandingRow {
                head: status_text(line),
                prs: line.prs.clone(),
                age_s: line.age_s,
                asks: &[],
            }),
    );
    if lines.is_empty() {
        text.push_str("no tasks\n");
    }
    text
}

/// The event log as text, one line per event.
#[must_use]
pub(crate) fn events(events: &[EventRecord]) -> String {
    if events.is_empty() {
        return "no events\n".to_owned();
    }
    let width = events
        .iter()
        .filter_map(|event| event.task.as_ref().map(String::len))
        .max()
        .unwrap_or(1);
    events.iter().fold(String::new(), |mut text, event| {
        let task = event.task.as_deref().unwrap_or("-");
        let _ = writeln!(
            text,
            "{}  {:<12} {task:<width$}  {:<16} {}",
            event.at,
            event.actor,
            event.kind,
            describe(event)
        );
        text
    })
}

fn describe(event: &EventRecord) -> String {
    let field = |key: &str| {
        event
            .data
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("?")
            .to_owned()
    };
    match event.kind.as_str() {
        "transition" => format!("{}: {} -> {}", field("trigger"), field("from"), field("to")),
        "refused" => format!(
            "{} refused in {}: {}",
            field("trigger"),
            field("state"),
            field("reason")
        ),
        "task-created" => format!("model {}, effort {}", field("model"), field("effort")),
        _ => event.data.to_string(),
    }
}

/// What a tick found and did.
#[must_use]
pub(crate) fn ticked(report: &TickReport, at: Option<&str>) -> String {
    let mut text = at.map_or_else(String::new, |time| format!("{time} "));
    text.push_str("tick");
    if !report.host_up {
        text.push_str(", terminal host not running");
    }
    if report.queue_paused {
        text.push_str(", queue paused: disk nearly full");
    }
    text.push('\n');
    if report.lines.is_empty()
        && report.started.is_empty()
        && report
            .update
            .as_ref()
            .is_none_or(|update| update.available.is_none())
    {
        text.push_str("nothing to report\n");
    }
    for line in &report.lines {
        let task = line.task.as_deref().unwrap_or("-");
        let _ = writeln!(
            text,
            "  {:<9} {} {task}: {}",
            format!("{:?}", line.status).to_lowercase(),
            line.rule,
            line.detail
        );
    }
    text.push_str(&pumped(&report.started));
    if let Some(usage) = report.usage.as_ref().filter(|usage| usage.inserted > 0) {
        let _ = writeln!(
            text,
            "  usage     {} new responses from {} transcripts",
            usage.inserted, usage.read
        );
    }
    if let Some(rolled) = &report.usage_rolled_up {
        let _ = writeln!(
            text,
            "  usage     summed {} responses before {} into {} daily rows",
            rolled.rows, rolled.before_day, rolled.days
        );
    }
    if let Some(available) = report.update.as_ref().and_then(|update| update.available) {
        let _ = writeln!(
            text,
            "  update    headwork {} is available; nothing is installed until the user asks",
            available.tag()
        );
    }
    text
}

/// What a park did.
#[must_use]
pub(crate) fn parked(report: &ParkReport) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "park {}", report.park);
    for session in &report.sessions {
        let recap = match session.recap {
            RecapSource::Session => "own recap",
            RecapSource::Mechanical => "mechanical recap",
        };
        let _ = writeln!(
            text,
            "  parked {} ({recap}, was {})",
            session.name, session.was
        );
        if let Some(snapshot) = &session.snapshot {
            let _ = writeln!(text, "    uncommitted changes saved as {snapshot}");
        }
        if let Some(question) = &session.open_question {
            let _ = writeln!(
                text,
                "    open question, asked again after the resume: {question}"
            );
        }
        if let Some(problem) = &session.problem {
            let _ = writeln!(text, "    problem: {problem}");
        }
    }
    for job in &report.jobs {
        let _ = writeln!(text, "  job {}: {}", job.label, job.outcome);
    }
    if report.sessions.is_empty() && report.jobs.is_empty() {
        text.push_str("  nothing was running\n");
    }
    text.push_str(if report.safe_to_restart {
        "safe to restart\n"
    } else {
        "NOT safe to restart: see the problems and jobs left running above\n"
    });
    text.push_str("to resume by itself at logon, run once (creating the task is yours):\n");
    text.push_str(&logon_task_command());
    text.push('\n');
    text
}

/// The command that registers `headwork resume --logon` as a scheduled task at logon of the current user.
#[must_use]
pub(crate) fn logon_task_command() -> String {
    let exe = std::env::current_exe().map_or_else(
        |_| "headwork.exe".to_owned(),
        |path| path.display().to_string(),
    );
    let head =
        "  schtasks /Create /SC ONLOGON /DELAY 0001:00 /RU \"%USERNAME%\" /TN \"headwork resume\"";
    format!("{head} /TR \"\\\"{exe}\\\" resume --logon --wait 180\" /F")
}

/// What a restart did.
#[must_use]
pub(crate) fn restarted(report: &RestartReport) -> String {
    let mut text = parked(&report.park);
    for item in &report.stopped {
        let state = if item.gone {
            "ended"
        } else {
            "still running after the kill"
        };
        let _ = writeln!(text, "  tick {}: {state}", item.daemon.pid);
    }
    if report.scheduler_run_ended {
        text.push_str("  the running scheduled tick was ended\n");
    }
    for holder in &report.holders {
        let _ = writeln!(
            text,
            "  {} holds {} (task {}), pid {}; left running",
            holder.image, holder.folder, holder.task, holder.pid
        );
    }
    for problem in &report.problems {
        let _ = writeln!(text, "  PROBLEM: {problem}");
    }
    if report.tick_started {
        text.push_str("  the scheduled tick was started again\n");
    }
    match &report.resume {
        Some(resumed_report) => text.push_str(&resumed(resumed_report)),
        None => text
            .push_str("not resumed: the park was not safe; fix it, then run `headwork resume`\n"),
    }
    text
}

/// What a resume did.
#[must_use]
pub(crate) fn resumed(report: &ResumeReport) -> String {
    if report.is_nothing_parked() {
        return "nothing parked; nothing to resume
"
        .to_owned();
    }
    let mut text = String::new();
    let park = report
        .park
        .map_or_else(|| "none (crash)".to_owned(), |id| id.to_string());
    let _ = writeln!(text, "resume of park {park}");
    for task in &report.tasks {
        let line = outcome_line(&task.outcome);
        let _ = writeln!(text, "  {}: {line}", task.name);
        if let Some(question) = &task.open_question {
            let _ = writeln!(text, "    asks again: {question}");
        }
    }
    for job in &report.jobs {
        let _ = writeln!(text, "  job {}: {}", job.label, job.outcome);
    }
    for job in &report.stopped {
        let _ = writeln!(
            text,
            "  job {} ({}): {}",
            job.label,
            job.id,
            headwork::ops::jobs::STOPPED_ON_PURPOSE
        );
    }
    if report.queue_started > 0 {
        let _ = writeln!(text, "  {} queued task(s) started", report.queue_started);
    }
    if let Some(left) = &report.left_by_pause {
        let _ = writeln!(text, "  {left}");
    }
    if !report.backlog.is_empty() {
        text.push_str(&headwork_core::backlog::render_backlog_section(
            &report.backlog,
        ));
    }
    let _ = writeln!(text, "summary: {}", report.summary);
    text
}

fn outcome_line(outcome: &TaskOutcome) -> String {
    match outcome {
        TaskOutcome::Fresh { surface, reason } => {
            format!("started fresh in {surface} ({reason})")
        }
        TaskOutcome::Skipped { reason } => format!("skipped: {reason}"),
        TaskOutcome::Failed { error } => format!("FAILED: {error}"),
        TaskOutcome::Dropped { reason } => format!("dropped: {reason}"),
    }
}

/// The registered jobs.
#[must_use]
pub(crate) fn jobs(jobs: &[headwork::ops::jobs::JobStatus]) -> String {
    if jobs.is_empty() {
        return "no registered jobs\n".to_owned();
    }
    let mut text = String::new();
    for status in jobs {
        let job = &status.job;
        let pid = job
            .pid
            .map_or_else(|| "-".to_owned(), |pid| pid.to_string());
        let _ = writeln!(
            text,
            "{:>3} {:<10} {:<10} pid {pid:<7} {} [{}]",
            job.id,
            job.state,
            job.park_policy,
            job.label,
            job.argv.join(" ")
        );
        if let Some(held) = status.held {
            let _ = writeln!(text, "      {held}");
        }
        if let Some(class) = status.waiting_for {
            let _ = writeln!(text, "      waiting for {class}");
        } else if let Some(class) = job.gate {
            let _ = writeln!(text, "      gate {class}");
        }
        if let Some(note) = &job.note {
            let _ = writeln!(text, "      {note}");
        }
    }
    text
}

/// What doctor found, one check per line with its fix beneath.
#[must_use]
pub(crate) fn doctored(report: &DoctorReport) -> String {
    let mut text = String::new();
    for check in &report.checks {
        let mark = match check.status {
            Status::Ok => "ok  ",
            Status::Warn => "warn",
            Status::Fail => "FAIL",
        };
        let _ = writeln!(text, "[{mark}] {:<14} {}", check.id, check.detail);
        if let Some(fix) = &check.fix {
            let _ = writeln!(text, "       fix: {fix}");
        }
    }
    let _ = writeln!(
        text,
        "\n{} ok, {} warnings, {} problems",
        report.count(Status::Ok),
        report.count(Status::Warn),
        report.count(Status::Fail)
    );
    text
}

/// Each flow with where it comes from, and its problems.
#[must_use]
pub(crate) fn flows_checked(reports: &[FlowReport]) -> String {
    let mut text = String::new();
    for report in reports {
        let mark = if report.ok() { "ok  " } else { "FAIL" };
        let origin = match &report.origin {
            FlowOrigin::Builtin => "built-in".to_owned(),
            FlowOrigin::Home(path) => path.display().to_string(),
        };
        let _ = writeln!(text, "[{mark}] {:<12} {origin}", report.name);
        if let Some(description) = &report.description {
            let _ = writeln!(text, "       {description}");
        }
        for problem in &report.problems {
            let _ = writeln!(text, "       {problem}");
        }
    }
    text
}

/// What an install did and how the running sessions pick it up.
#[must_use]
pub(crate) fn installed(report: &InstallReport, sessions: &[SessionBuild]) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "installed {} ({})",
        slashed(&report.target),
        report.stamp
    );
    for path in &report.removed {
        let _ = writeln!(text, "  deleted {}", slashed(path));
    }
    for path in &report.kept {
        let _ = writeln!(
            text,
            "  kept {} (still running; the next install deletes it)",
            slashed(path)
        );
    }
    let _ = writeln!(
        text,
        "hooks, the CLI, finishers, park and resume use the new build from their next call"
    );
    if !sessions.is_empty() {
        let _ = writeln!(text, "{}", reload::summary(sessions));
        if !reload::named(sessions, Freshness::Pinned).is_empty() {
            let _ = writeln!(text, "  fix: {}", reload::PINNED_FIX);
        }
    }
    text
}

/// The shadow log by rule.
#[must_use]
pub(crate) fn shadowed(report: &ShadowReport) -> String {
    let mut text = String::new();
    let window = report
        .since
        .as_ref()
        .map_or_else(String::new, |since| format!(" since {since}"));
    let _ = writeln!(
        text,
        "shadow: {} events{window} from {} sessions over {} days ({}), {} would-deny",
        report.events,
        report.sessions,
        report.days.len(),
        match (report.days.first(), report.days.last()) {
            (Some(first), Some(last)) => format!("{first} to {last}"),
            _ => "no events".to_owned(),
        },
        report.would_deny
    );
    for rule in &report.rules {
        let _ = writeln!(
            text,
            "\n{}{} x{}  {}\n  tools: {}\n  tasks: {}",
            rule.rule,
            match (rule.enforced, rule.retired) {
                (_, true) => " [retired]",
                (true, false) => " [enforced]",
                (false, false) => "",
            },
            rule.count,
            rule.reason,
            rule.tools.join(", "),
            rule.tasks.join(", ")
        );
        for sample in &rule.samples {
            let _ = writeln!(text, "  {} {} {}", sample.at, sample.tool, sample.input);
        }
    }
    if report.rules.is_empty() {
        text.push_str("no rule would have denied anything\n");
    }
    text.push_str(&verdict_dates(&report.deadlines));
    text
}

/// The verdict date of each log-only rule and shadow stage, the overdue ones named first.
#[must_use]
pub(crate) fn verdict_dates(deadlines: &[Deadline]) -> String {
    let mut text = String::new();
    let overdue: Vec<&Deadline> = deadlines
        .iter()
        .filter(|deadline| deadline.overdue)
        .collect();
    if !overdue.is_empty() {
        let _ = writeln!(text, "\nPAST THEIR VERDICT DATE: {}", overdue.len());
        for deadline in &overdue {
            let _ = writeln!(
                text,
                "  {} {} was due {}",
                deadline.kind, deadline.name, deadline.by
            );
        }
    }
    let _ = writeln!(
        text,
        "\nverdict dates ({} log-only rules and shadow stages):",
        deadlines.len()
    );
    for deadline in deadlines {
        let _ = writeln!(
            text,
            "  {:<5} {:<28} {}{}",
            deadline.kind,
            deadline.name,
            deadline.by,
            if deadline.overdue { "  OVERDUE" } else { "" }
        );
    }
    text
}

fn usage_row(text: &mut String, row: &UsageRow, width: usize) {
    let tokens = &row.total.tokens;
    let hit = tokens
        .cache_hit_permille()
        .map_or_else(|| "-".to_owned(), |permille| format!("{}%", permille / 10));
    let web = tokens.web_searches.saturating_add(tokens.web_fetches);
    let _ = writeln!(
        text,
        "{:<width$}  {:>6}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>4}  {:>4}  {:>9}",
        row.total.key,
        short_count(row.total.responses),
        short_count(tokens.input),
        short_count(tokens.cache_write_5m),
        short_count(tokens.cache_write_1h),
        short_count(tokens.cache_read),
        short_count(tokens.output),
        short_count(tokens.thinking),
        short_count(tokens.total()),
        hit,
        short_count(web),
        row.dollars,
    );
}

/// The quiet gaps of `headwork usage --stalls`: the gaps and hours per cause, then each gap.
#[must_use]
pub(crate) fn usage_stalls(report: &StallReport) -> String {
    let mut text = format!(
        "{} quiet gaps of 30 min or more since {}, {:.1} h\n\n",
        report.gaps, report.since, report.hours
    );
    for cause in &report.causes {
        let _ = writeln!(
            text,
            "  {:<22} {:>3}  {:>6.1} h",
            cause.let_through.word(),
            cause.gaps,
            cause.hours
        );
    }
    text.push('\n');
    for stall in &report.stalls {
        let _ = writeln!(
            text,
            "{} -> {}  {:>5.1} h  {:<10} {:<22} ended by {}  {}",
            stamp(stall.from),
            stamp(stall.to),
            hours_of_stall(stall.seconds()),
            stall.state.map_or("?", |state| state.as_str()),
            stall.let_through.word(),
            stall.ended_by.word(),
            stall.task,
        );
    }
    text
}

fn hours_of_stall(seconds: i64) -> f64 {
    f64::from(u32::try_from(seconds.max(0)).unwrap_or(u32::MAX)) / 3600.0
}

/// The token totals of `headwork usage`, one line per group and the sum.
#[must_use]
pub(crate) fn usage(report: &UsageReport) -> String {
    let mut text = String::new();
    if let Some(ingest) = &report.ingest {
        let _ = writeln!(
            text,
            "read {} of {} transcripts: {} response lines, {} new responses{}",
            ingest.read,
            ingest.files,
            ingest.responses,
            ingest.inserted,
            if ingest.retagged > 0 {
                format!(", {} re-tagged", ingest.retagged)
            } else {
                String::new()
            }
        );
        for error in &ingest.errors {
            let _ = writeln!(text, "  unreadable: {error}");
        }
    }
    let scope = [
        report
            .task
            .as_ref()
            .map(|task| format!("task {task} and its parts")),
        report.since.as_ref().map(|since| format!("since {since}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let _ = writeln!(
        text,
        "tokens by {}{}",
        report.by,
        if scope.is_empty() {
            String::new()
        } else {
            format!(", {}", scope.join(", "))
        }
    );
    if report.rows.is_empty() {
        text.push_str(
            "no usage recorded
",
        );
        return text;
    }
    if report.by == UsageGroup::Delegation {
        delegation_table(&mut text, report);
        return text;
    }
    let width = report
        .rows
        .iter()
        .map(|row| row.total.key.chars().count())
        .chain([report.by.as_str().len(), "total".len()])
        .max()
        .unwrap_or(0);
    let _ = writeln!(
        text,
        "{:<width$}  {:>6}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>7}  {:>4}  {:>4}  {:>9}",
        report.by.as_str(),
        "resp",
        "input",
        "cw5m",
        "cw1h",
        "cread",
        "output",
        "think",
        "total",
        "hit",
        "web",
        "estimate"
    );
    for row in &report.rows {
        usage_row(&mut text, row, width);
    }
    if report.rows.len() > 1 {
        usage_row(&mut text, &report.total, width);
    }
    if !report.unpriced.is_empty() {
        let _ = writeln!(
            text,
            "no price for: {} (estimates at API list prices, never a bill)",
            report.unpriced.join(", ")
        );
    }
    text
}

fn percent_cell(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |percent| format!("{percent}%"))
}

fn delegation_table(text: &mut String, report: &UsageReport) {
    let width = report
        .delegation
        .iter()
        .map(|line| line.role.chars().count())
        .chain(["role".len()])
        .max()
        .unwrap_or(0);
    let _ = writeln!(
        text,
        "{:<width$}  {:>9}  {:>9}  {:>8}  {:>9}  {:>6}  {:>8}  {:>7}",
        "role", "main resp", "main cost", "sub resp", "sub cost", "sub %", "opus sub", "ctx med"
    );
    for line in &report.delegation {
        let context = line
            .median_main_context
            .map_or_else(|| "-".to_owned(), |tokens| format!("{}k", tokens / 1000));
        let _ = writeln!(
            text,
            "{:<width$}  {:>9}  {:>9}  {:>8}  {:>9}  {:>6}  {:>8}  {:>7}",
            line.role,
            short_count(line.main_responses),
            line.main_dollars,
            short_count(line.sub_responses),
            line.sub_dollars,
            percent_cell(line.subagent_cost_pct),
            percent_cell(line.opus_of_subagent_pct),
            context,
        );
    }
    text.push_str(
        "sub %: subagent share of the role cost; opus sub: share of subagent cost on Opus; ctx med: median main context
(input + cache), per-response rows only
",
    );
    if !report.unpriced.is_empty() {
        let _ = writeln!(
            text,
            "no price for: {} (estimates at API list prices, never a bill)",
            report.unpriced.join(", ")
        );
    }
}

/// What transcripts cannot show.
#[must_use]
pub(crate) fn usage_gaps(gaps: &[&str]) -> String {
    let mut text = String::from(
        "
not counted:
",
    );
    for gap in gaps {
        let _ = writeln!(text, "  - {gap}");
    }
    text
}

/// What `clean` did, or would do, per project.
#[must_use]
pub(crate) fn cleaned(report: &CleanReport) -> String {
    let mut text = String::new();
    if report.dry_run {
        text.push_str("dry run: nothing changed\n");
    }
    for project in &report.projects {
        let _ = writeln!(text, "\n{} ({})", project.project, project.main);
        if let Some(error) = &project.error {
            let _ = writeln!(text, "  cannot read: {error}");
        }
        if let Some(error) = &project.fetch_error {
            let _ = writeln!(text, "  fetch failed, judged on older remote refs: {error}");
        }
        if project.error.is_none() && project.worktrees.is_empty() {
            text.push_str("  no other worktrees\n");
        }
        for worktree in &project.worktrees {
            let what = match &worktree.outcome {
                CleanOutcome::WouldRemove => "would remove".to_owned(),
                CleanOutcome::Removed => "removed".to_owned(),
                CleanOutcome::WouldPrune => "would forget (folder gone)".to_owned(),
                CleanOutcome::Pruned => "forgot (folder gone)".to_owned(),
                CleanOutcome::Left { reason } => format!("left: {reason}"),
                CleanOutcome::Failed { error } => format!("FAILED: {error}"),
            };
            let branch = worktree
                .branch
                .as_deref()
                .map_or_else(String::new, |branch| format!(" [{branch}]"));
            let _ = writeln!(
                text,
                "  {}{branch} ({})\n    {what}",
                worktree.path, worktree.owner
            );
            if let Some(note) = &worktree.note {
                let _ = writeln!(text, "    {note}");
            }
        }
        for branch in &project.branches {
            let what = match &branch.outcome {
                BranchOutcome::WouldDelete => "would delete: it landed".to_owned(),
                BranchOutcome::Deleted => "deleted: it landed".to_owned(),
                BranchOutcome::Left { reason } => format!("left: {reason}"),
                BranchOutcome::Failed { error } => format!("FAILED: {error}"),
            };
            let _ = writeln!(
                text,
                "  branch {} ({})\n    {what}",
                branch.branch, branch.owner
            );
        }
        if let Some(gc) = &project.gc {
            let line = match gc {
                GcOutcome::WouldRun => "git gc: would run".to_owned(),
                GcOutcome::Ran => "git gc: ran".to_owned(),
                GcOutcome::Skipped { reason } => format!("git gc: skipped, {reason}"),
                GcOutcome::Failed { error } => format!("git gc: FAILED: {error}"),
            };
            let _ = writeln!(text, "  {line}");
        }
    }
    if report.locks.removed > 0 {
        let verb = if report.dry_run {
            "would remove"
        } else {
            "removed"
        };
        let _ = writeln!(
            text,
            "
close locks: {verb} {}",
            report.locks.removed
        );
    }
    for error in &report.locks.errors {
        let _ = writeln!(text, "close locks: {error}");
    }
    text
}

/// The Remote Control leftovers as text: a count, then one line each with the Remote Control name, task, role, end time and
/// reason.
#[must_use]
pub(crate) fn leftovers(found: &[Leftover]) -> String {
    if found.is_empty() {
        return "no Remote Control leftovers\n".to_owned();
    }
    let width = found
        .iter()
        .map(|leftover| leftover.rc_name.len())
        .max()
        .unwrap_or(0);
    let task_width = found
        .iter()
        .map(|leftover| leftover.task.as_deref().map_or(1, str::len))
        .max()
        .unwrap_or(1);
    let mut text = format!(
        "{} Remote Control {}: archive them in the Claude app, then run `headwork leftovers clear`\n",
        found.len(),
        if found.len() == 1 {
            "leftover"
        } else {
            "leftovers"
        },
    );
    for leftover in found {
        let _ = writeln!(
            text,
            "  {:<width$}  {:<task_width$}  {:<12} {}  {}",
            leftover.rc_name,
            leftover.task.as_deref().unwrap_or("-"),
            leftover.role,
            leftover
                .ended_at
                .get(..16)
                .map_or_else(|| leftover.ended_at.clone(), |at| at.replace('T', " ")),
            leftover.reason,
        );
    }
    text
}

/// What `reap` ended, or would end, and the leftovers it left running.
#[must_use]
pub(crate) fn reaped(report: &ReapReport) -> String {
    let mut text = String::new();
    let verb = if report.dry_run { "would end" } else { "ended" };
    if report.ended.is_empty() {
        let _ = writeln!(text, "nothing to reap");
    } else {
        let _ = writeln!(text, "{verb} {} processes", report.ended.len());
    }
    for reaped in &report.ended {
        let why = match &reaped.why {
            ReapReason::Session { name } => format!("left by {name}"),
            ReapReason::Orphan => "orphaned and idle".to_owned(),
        };
        let outcome = match &reaped.outcome {
            ReapOutcome::WouldEnd | ReapOutcome::Ended => String::new(),
            ReapOutcome::Gone => " (already gone)".to_owned(),
            ReapOutcome::Failed { error } => format!(" (failed: {error})"),
        };
        let _ = writeln!(
            text,
            "  {:>6} {:<16} {why}{outcome}",
            reaped.pid, reaped.image
        );
    }
    if !report.spared.is_empty() {
        let _ = writeln!(text, "left running:");
    }
    for spared in &report.spared {
        let why = match &spared.why {
            Spare::Protected {
                session: Some(name),
            } => {
                format!(
                    "left by {name}, but is, runs under or started claude, me-studio, headwork or a job"
                )
            }
            Spare::Protected { session: None } => {
                "orphaned, but is, runs under or started claude, me-studio, headwork or a job"
                    .to_owned()
            }
            Spare::RunsOthers => "orphaned shell running other programs".to_owned(),
            Spare::Busy => "orphaned shell, not idle for 10 minutes".to_owned(),
        };
        let _ = writeln!(text, "  {:>6} {:<16} {why}", spared.pid, spared.image);
    }
    if !report.shells_judged {
        let _ = writeln!(
            text,
            "orphaned shells not judged: Git Bash's process list (`ps -el`) could not be read"
        );
    }
    text
}

/// What `tick --install` or `--uninstall` did.
#[must_use]
pub(crate) fn scheduled(report: &ScheduleReport) -> String {
    let what = match report.change {
        Change::Created => "created",
        Change::Replaced => "replaced",
        Change::Removed => "removed",
        Change::Absent => "was not there; nothing removed",
    };
    let mut text = format!(
        "{} \"{}\" {what}\n",
        headwork_core::Platform::current().scheduler_entry(),
        report.task
    );
    if let Some(command) = &report.command {
        let _ = writeln!(
            text,
            "  one long-lived loop, kept running, current user: {command}"
        );
    }
    text
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "tests fail loudly on an unexpected error"
)]
mod tests {
    use std::collections::BTreeMap;

    #[test]
    fn shadowed_labels_a_retired_rule() {
        let report = headwork::ops::shadow::ShadowReport {
            enforce_rules: Vec::new(),
            since: None,
            events: 1,
            days: Vec::new(),
            sessions: 1,
            would_deny: 1,
            deadlines: Vec::new(),
            rules: vec![headwork::ops::shadow::RuleHits {
                rule: "stop-wait-unwatched".to_owned(),
                enforced: false,
                retired: true,
                count: 1,
                reason: "r".to_owned(),
                tools: Vec::new(),
                tasks: Vec::new(),
                samples: Vec::new(),
            }],
        };
        assert!(
            super::shadowed(&report).contains("stop-wait-unwatched [retired] x1"),
            "labelled"
        );
    }

    #[test]
    fn cleaned_names_the_close_lock_sweep() {
        let report = super::CleanReport {
            dry_run: true,
            projects: Vec::new(),
            locks: headwork::ops::clean::LockSweep {
                removed: 2,
                errors: vec!["removing x.lock: denied".to_owned()],
            },
        };
        let text = super::cleaned(&report);
        assert!(text.contains("close locks: would remove 2"), "{text}");
        assert!(
            text.contains("close locks: removing x.lock: denied"),
            "{text}"
        );
    }

    use std::path::Path;

    use headwork_core::{
        Actor, AskKind, Config, PermissionMode, PlaceKind, ProjectName, Role, Slug, TaskRequest,
        Trigger,
    };
    use headwork_store::{EventFilter, NewAsk, NewSession, NewTask, Place, Store};

    fn store() -> (Store, Config) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/config.toml");
        let config = Config::parse(&std::fs::read_to_string(path).unwrap(), "config.toml").unwrap();
        let mut store = Store::open_in_memory().unwrap();
        store.sync_projects(&config).unwrap();
        (store, config)
    }

    fn task(store: &mut Store, config: &Config, project: &str, slug: &str) -> headwork_store::Task {
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new(project).unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: headwork_core::TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        store.create_task(config, &new, Actor::User).unwrap()
    }

    fn standing_new(
        slug: &str,
        keep: bool,
        shape: headwork_core::TaskShape<headwork_store::TaskId>,
    ) -> NewTask {
        NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape,
            holds: headwork_core::backlog::TaskHolds::default(),
        }
    }

    #[test]
    fn a_standing_lead_keeps_its_asks_and_its_part_stays_in_the_tree() {
        let (mut store, config) = store();
        let lead = standing_new("lead", true, headwork_core::TaskShape::Lead);
        let lead = store.create_task(&config, &lead, Actor::User).unwrap();
        let part = headwork_core::TaskShape::Part { parent: lead.id };
        let part = standing_new("helper", false, part);
        store.create_task(&config, &part, Actor::User).unwrap();
        store
            .open_ask(
                &NewAsk {
                    task_id: Some(lead.id),
                    session_id: None,
                    kind: AskKind::Question,
                    question: "Which one?".to_owned(),
                    options: vec!["a".to_owned()],
                    header: None,
                },
                Actor::Worker,
            )
            .unwrap();
        let prices = headwork_core::usage::UsageConfig::default();
        let board = super::board(&store.board(false).unwrap(), &prices);
        let (tree, group) = board.split_once("\nStanding\n").unwrap();
        assert!(tree.contains("me-sim-helper"), "{board}");
        assert!(
            tree.contains(&format!("(part of #{})", lead.id.0)),
            "{board}"
        );
        assert!(!tree.contains("Which one?"), "{board}");
        assert!(group.starts_with("  me-sim-lead  queued"), "{board}");
        assert!(group.contains("Which one? [1 a]"), "{board}");
        let lines = headwork::ops::status::status(&store, false, &prices).unwrap();
        let text = super::statuses(&lines);
        let (_, standing) = text.split_once("\nStanding\n").unwrap();
        assert!(standing.starts_with("  me-sim-lead: needs you"), "{text}");
        assert!(standing.contains("  PR none  age 0m"), "{text}");
    }

    #[test]
    fn a_standing_session_leaves_the_tree_for_its_group() {
        let (mut store, config) = store();
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new("watcher").unwrap(),
                kind: "scene".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: true,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: headwork_core::TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        store.create_task(&config, &new, Actor::User).unwrap();
        task(&mut store, &config, "me-sim", "plain");
        let prices = headwork_core::usage::UsageConfig::default();
        let board = super::board(&store.board(false).unwrap(), &prices);
        let (tree, group) = board.split_once("\nStanding\n").unwrap();
        assert!(tree.contains("me-sim-plain"), "{board}");
        assert!(!tree.contains("me-sim-watcher"), "{board}");
        assert!(
            group.starts_with("  me-sim-watcher  queued  PR none  age 0m\n"),
            "{board}"
        );
        let lines = headwork::ops::status::status(&store, false, &prices).unwrap();
        assert_eq!(
            lines
                .iter()
                .map(|line| (line.task.as_str(), line.keep))
                .collect::<Vec<_>>(),
            [("me-sim-plain", false), ("me-sim-watcher", true)],
            "standing last"
        );
        let text = super::statuses(&lines);
        assert!(
            text.ends_with("\nStanding\n  me-sim-watcher: queued  PR none  age 0m\n"),
            "{text}"
        );
    }

    #[test]
    fn board_and_log_show_the_effort_next_to_the_model() {
        let (mut store, config) = store();
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new("deep").unwrap(),
                kind: "scene".to_owned(),
                model: Some(headwork_core::Model::Opus),
                effort: Some(headwork_core::Effort::Xhigh),
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape: headwork_core::TaskShape::Plain,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        store.create_task(&config, &new, Actor::User).unwrap();
        let text = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        assert!(text.contains("opus   xhigh  "), "{text}");
        let uncapped = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        assert!(uncapped.contains(" live"), "{uncapped}");
        assert!(!uncapped.contains("slots"), "{uncapped}");
        let log = super::events(
            &store
                .events(EventFilter {
                    task: None,
                    limit: 50,
                })
                .unwrap(),
        );
        assert!(log.contains("model opus, effort xhigh"), "{log}");
    }

    fn shaped(
        store: &mut Store,
        config: &Config,
        slug: &str,
        shape: headwork_core::TaskShape<headwork_store::TaskId>,
    ) -> headwork_store::Task {
        let new = NewTask {
            request: TaskRequest {
                project: ProjectName::new("me-sim").unwrap(),
                slug: Slug::new(slug).unwrap(),
                kind: "task".to_owned(),
                model: None,
                effort: None,
                in_main: false,
                keep: false,
                close: headwork_core::CloseMode::Confirm,
                review: None,
                decision: None,
                merge: headwork_core::MergeMode::Ask,
            },
            brief_path: "brief.md".to_owned(),
            depends_on: None,
            permission_mode: PermissionMode::Auto,
            shape,
            holds: headwork_core::backlog::TaskHolds::default(),
        };
        store.create_task(config, &new, Actor::User).unwrap()
    }

    #[test]
    fn board_prints_each_lead_with_its_parts_under_it() {
        let (mut store, config) = store();
        let lead = shaped(&mut store, &config, "big", headwork_core::TaskShape::Lead);
        task(&mut store, &config, "me-sim", "other");
        let part = headwork_core::TaskShape::Part { parent: lead.id };
        shaped(&mut store, &config, "big-review", part);
        let text = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        let rows: Vec<&str> = text.lines().filter(|line| line.contains(" #")).collect();
        assert_eq!(rows.len(), 3, "{text}");
        assert!(
            rows[0].contains("me-sim-big ") && rows[0].contains("(lead)"),
            "{text}"
        );
        assert!(
            rows[1].trim_start().starts_with("└ #3") && rows[1].contains("me-sim-big-review"),
            "{text}"
        );
        assert!(rows[2].contains("me-sim-other"), "{text}");
        let lines = super::statuses(
            &headwork::ops::status::status(
                &store,
                false,
                &headwork_core::usage::UsageConfig::default(),
            )
            .unwrap(),
        );
        assert_eq!(
            lines, "me-sim-big: queued\nme-sim-other: queued\n",
            "one line per top-level task"
        );
    }

    #[test]
    fn board_shows_whether_a_session_has_a_pane_or_a_tab() {
        let (mut store, config) = store();
        let mut place = |slug: &str, pane: Option<&str>, kind: Option<PlaceKind>| {
            let made = task(&mut store, &config, "me-sim", slug);
            let id = format!("00000000-0000-0000-0000-00000000000{}", made.id.0);
            store
                .record_session(
                    &NewSession {
                        id: id.clone(),
                        task_id: Some(made.id),
                        role: Role::Worker,
                        rc_name: made.name.to_string(),
                        host: "zellij".to_owned(),
                        host_workspace: None,
                        host_surface: None,
                    },
                    Actor::User,
                )
                .unwrap();
            let surface = format!("surf-{slug}");
            store
                .set_session_place(
                    &id,
                    &Place {
                        workspace: "ws-1",
                        surface: &surface,
                        pane,
                        kind,
                    },
                    Actor::User,
                )
                .unwrap();
        };
        place("own", Some("pane-1"), Some(PlaceKind::Pane));
        place("stacked", Some("pane-1"), Some(PlaceKind::Tab));
        place("tabbed", None, Some(PlaceKind::Tab));
        let text = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        assert!(text.contains("surf-own in its own pane pane-1"), "{text}");
        assert!(text.contains("surf-stacked as a tab of pane-1"), "{text}");
        assert!(text.contains("surf-tabbed as a tab\n"), "{text}");
    }

    #[test]
    fn board_shows_a_lead_in_its_own_workspace() {
        let (mut store, config) = store();
        let lead = shaped(&mut store, &config, "big", headwork_core::TaskShape::Lead);
        let id = "00000000-0000-0000-0000-0000000000aa".to_owned();
        store
            .record_session(
                &NewSession {
                    id: id.clone(),
                    task_id: Some(lead.id),
                    role: Role::Worker,
                    rc_name: lead.name.to_string(),
                    host: "zellij".to_owned(),
                    host_workspace: None,
                    host_surface: None,
                },
                Actor::User,
            )
            .unwrap();
        store
            .set_session_place(
                &id,
                &Place {
                    workspace: "ws-lead",
                    surface: "surf-lead",
                    pane: Some("pane-9"),
                    kind: Some(PlaceKind::Pane),
                },
                Actor::User,
            )
            .unwrap();
        let text = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        assert!(
            text.contains("surf-lead in its own workspace ws-lead"),
            "{text}"
        );
        assert!(!text.contains("pane-9"), "{text}");
    }

    #[test]
    fn a_top_level_task_line_names_its_stage() {
        let (mut store, config) = store();
        let sand = task(&mut store, &config, "me-sim", "sand-cascade");
        let board = store.board(false).unwrap();
        let stages = BTreeMap::from([(sand.id.0, "Working")]);
        let prices = headwork_core::usage::UsageConfig::default();
        let text = super::board_with(&board, &prices, None, 0, &stages);
        assert!(text.contains("[Working]"), "{text}");
        let plain = super::board_with(&board, &prices, None, 0, &BTreeMap::new());
        assert!(!plain.contains("[Working]"), "{plain}");
    }

    #[test]
    fn the_items_text_lists_the_seven_stages_in_order() {
        let kanban = headwork_core::kanban::build(
            &[],
            &[],
            &[],
            &BTreeMap::new(),
            &headwork_core::backlog::BacklogDate::parse("2026-11-28").unwrap(),
            &headwork_core::kanban::Marks::default(),
            &headwork_core::kanban::Options::default(),
        );
        let text = super::items(&kanban);
        let names: Vec<&str> = text
            .lines()
            .map(|line| line.split(" (").next().unwrap_or(line))
            .collect();
        assert_eq!(
            names,
            [
                "Analyze",
                "To Do",
                "In progress",
                "Needs you",
                "On hold",
                "Paused",
                "Standing"
            ],
            "{text}"
        );
    }

    #[test]
    fn board_prints_the_gates_line_under_the_header() {
        let (store, _) = store();
        let text = super::board_with(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
            Some("Gates: cpu 0/3 \u{b7} gpu 0/2\n"),
            0,
            &BTreeMap::new(),
        );
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("machine "), "{text}");
        assert_eq!(lines[1], "Gates: cpu 0/3 \u{b7} gpu 0/2", "{text}");
    }

    #[test]
    fn board_counts_remote_control_leftovers_only_when_there_are_some() {
        let (store, _) = store();
        let board = store.board(false).unwrap();
        let prices = headwork_core::usage::UsageConfig::default();
        let quiet = super::board_with(&board, &prices, None, 0, &BTreeMap::new());
        assert!(!quiet.contains("leftovers"), "{quiet}");
        let loud = super::board_with(&board, &prices, None, 3, &BTreeMap::new());
        assert_eq!(
            loud.lines().nth(1),
            Some("Remote Control leftovers: 3 (headwork leftovers)"),
            "{loud}"
        );
    }

    #[test]
    fn leftovers_list_prints_name_task_role_time_and_reason() {
        let found = [headwork_core::leftover::Leftover {
            session: "s1".to_owned(),
            rc_name: "me-sim-a".to_owned(),
            task: Some("me-sim-a".to_owned()),
            role: "worker".to_owned(),
            ended_at: "2026-11-26T10:00:00.000Z".to_owned(),
            reason: headwork_core::leftover::Reason::EndUnknown,
        }];
        let text = super::leftovers(&found);
        assert!(text.starts_with("1 Remote Control leftover"), "{text}");
        assert!(text.contains("me-sim-a"), "{text}");
        assert!(text.contains("2026-11-26 10:00"), "{text}");
        assert!(text.contains("end unknown"), "{text}");
        assert_eq!(
            super::leftovers(&[]),
            "no Remote Control leftovers\n",
            "empty"
        );
    }

    #[test]
    fn the_board_line_of_an_open_pull_request_names_failing_checks_and_conflicts_but_a_merged_one_does_not()
     {
        use headwork_core::{ChecksState, Mergeable, PrFacts};
        use headwork_store::PrSeen;
        let (mut store, config) = store();
        let sand = task(&mut store, &config, "me-sim", "sand-cascade");
        let url = "https://github.com/o/r/pull/9";
        let seen = |state| PrSeen {
            repo: "o/r",
            number: 9,
            url,
            state,
        };
        store
            .record_pr(sand.id, &seen("open"), Actor::Tick)
            .unwrap();
        let facts = PrFacts {
            checks: ChecksState::Failing,
            mergeable: Mergeable::Conflicting,
            ..PrFacts::default()
        };
        store.record_pr_facts(sand.id, url, &facts).unwrap();
        let show = |store: &Store| {
            super::board(
                &store.board(true).unwrap(),
                &headwork_core::usage::UsageConfig::default(),
            )
        };
        let text = show(&store);
        assert!(
            text.contains(" · PR open https://github.com/o/r/pull/9 · checks failing · conflicts"),
            "{text}"
        );
        store
            .record_pr(sand.id, &seen("merged"), Actor::Tick)
            .unwrap();
        let text = show(&store);
        assert!(
            text.contains(" · PR merged https://github.com/o/r/pull/9"),
            "{text}"
        );
        assert!(
            !text.contains("checks failing") && !text.contains("conflicts"),
            "{text}"
        );
    }

    #[test]
    fn board_lists_projects_tasks_and_asks() {
        let (mut store, config) = store();
        let sand = task(&mut store, &config, "me-sim", "sand-cascade");
        let ask = NewAsk {
            task_id: Some(sand.id),
            session_id: None,
            kind: AskKind::Review,
            question: "Ship it?".to_owned(),
            options: vec!["Good, ship it".to_owned(), "Drop it".to_owned()],
            header: None,
        };
        store.open_ask(&ask, Actor::Hook).unwrap();
        let text = super::board(
            &store.board(false).unwrap(),
            &headwork_core::usage::UsageConfig::default(),
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("machine normal · 0 live · 1 ask waiting"),
            "{text}"
        );
        assert!(text.contains("me-sim (S:/Code/me-sim/me-sim)"), "{text}");
        assert!(
            text.contains("#1   me-sim-sand-cascade  queued      sonnet ?      scene"),
            "{text}"
        );
        assert!(
            text.contains("ask 1 review open: Ship it? [1 Good, ship it] [2 Drop it]"),
            "{text}"
        );
        assert!(
            text.contains("work-service (~/work/service)\n  no tasks"),
            "{text}"
        );
    }

    #[test]
    fn log_describes_transitions_and_refusals() {
        let (mut store, config) = store();
        let sand = task(&mut store, &config, "me-sim", "sand");
        assert!(
            store
                .transition(sand.id, &Trigger::Park, Actor::User)
                .is_err(),
            "queued cannot park"
        );
        store.start_task(sand.id, Actor::Tick).unwrap();
        let text = super::events(
            &store
                .events(EventFilter {
                    task: Some(sand.id),
                    limit: 10,
                })
                .unwrap(),
        );
        assert!(
            text.contains("user         me-sim-sand  refused          park refused in queued:"),
            "{text}"
        );
        assert!(
            text.contains("tick         me-sim-sand  transition       start: queued -> spawning"),
            "{text}"
        );
        assert_eq!(super::events(&[]), "no events\n", "empty log");
    }

    #[test]
    fn graph_lists_nodes_counts_edges_and_escapes_unsafe_characters() {
        use std::collections::BTreeMap;

        use headwork_core::TaskState;
        use headwork_core::graph::{Edge, EdgeKind, Graph, Node, Shape};

        let node = |id: &str, shape: Shape, label: &str| Node {
            id: id.to_owned(),
            shape,
            label: label.to_owned(),
            start: None,
            end: None,
            details: BTreeMap::new(),
            tokens: None,
            badges: BTreeMap::new(),
        };
        let view = Graph {
            at: Some("2026-11-23T08:00:00.000Z".to_owned()),
            nodes: vec![
                node("task:1", Shape::Lead(TaskState::Working), "headwork-lead"),
                node("external:00ff", Shape::External, "evil\u{1b}[2J\u{202e}x"),
            ],
            edges: vec![Edge {
                id: "message:task:1->external:00ff".to_owned(),
                kind: EdgeKind::Message,
                source: "task:1".to_owned(),
                target: "external:00ff".to_owned(),
                weight: 3,
                label: Some("hi\nthere".to_owned()),
                at: None,
            }],
            skipped: vec!["event 9 (task 1): unknown task state `sleeping`".to_owned()],
        };
        let text = super::graph(&view);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.first().copied(),
            Some("at 2026-11-23T08:00:00.000Z"),
            "the instant"
        );
        assert!(
            lines.contains(&"lead headwork-lead [working]  task:1"),
            "{text}"
        );
        assert!(
            lines.contains(&r"external evil\u{1b}[2J\u{202e}x  external:00ff"),
            "escaped: {text}"
        );
        assert!(
            lines.contains(&r#"task:1 -message-> external:00ff x3 "hi\u{a}there""#),
            "weight and label: {text}"
        );
        assert!(
            lines.contains(&"skipped event 9 (task 1): unknown task state `sleeping`"),
            "skipped: {text}"
        );
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{202e}'),
            "no raw escape"
        );
        assert!(
            super::graph(&Graph::default()).is_empty(),
            "nothing to draw"
        );
    }
}
