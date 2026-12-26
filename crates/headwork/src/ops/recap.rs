//! Recaps (design section 6): what a session was doing, its next step and what runs, kept in the store and written to
//! `handoffs/<name>.md`, where the resumed session reads it.
//!
//! A session writes its own with the MCP `recap` tool. When it cannot (a park deadline, a crash, a close), the tool
//! writes a mechanical one from the store and the worktree.

use headwork_adapters::spawn::Logged;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use headwork_core::{Actor, ParkCause, RecapKind};
use headwork_store::{EVENT_TOOL, EventFilter, EventRecord, JobRow, NewRecap, Store, Task};

use super::Env;

/// A task's newest recap as `headwork recap <name>` prints it: the digest section, then the recap with its kind and time.
///
/// # Errors
///
/// Fails when no task has this name or the store cannot be read.
pub fn newest_text(store: &Store, config: &headwork_core::Config, name: &str) -> Result<String> {
    let task = store
        .find_task(name)?
        .with_context(|| format!("no task named `{name}`"))?;
    Ok(match store.latest_recap(task.id)? {
        Some(recap) => format!(
            "{}{} ({}, {})\n\n{}\n",
            super::digest::section(store, config),
            task.name,
            recap.kind,
            recap.created_at,
            recap.body
        ),
        None => format!("{} has no recap\n", task.name),
    })
}

/// How many changed files a recap lists.
const FILE_LIMIT: usize = 20;

/// How many log events a recap lists.
const EVENT_LIMIT: u32 = 40;

/// How many characters of an event's details a recap keeps.
const DETAIL_LIMIT: usize = 160;

/// Event types too frequent to say anything about where a session stood, left out of the query itself.
const NOISY_EVENTS: [&str; 1] = [EVENT_TOOL];

/// How many answered questions a mechanical recap carries, newest last.
const ANSWERED_LIMIT: usize = 5;

/// A question or an answer on one line, cut short.
fn cut(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > DETAIL_LIMIT {
        one_line.chars().take(DETAIL_LIMIT).collect::<String>() + "..."
    } else {
        one_line
    }
}

/// The log lines of `events`, newest last, noisy types left out and details cut short.
fn event_lines(events: &[EventRecord]) -> String {
    let mut text = String::new();
    for event in events {
        let mut data = event.data.clone();
        if let Some(fields) = data.as_object_mut() {
            fields.remove("screen");
        }
        let detail = cut(&data.to_string());
        let detail = if detail == "null" || detail == "{}" {
            String::new()
        } else {
            format!(" {detail}")
        };
        let _ = writeln!(
            text,
            "  - {} {} {}{detail}",
            event.at, event.actor, event.kind
        );
    }
    text
}

/// What `git` prints for `args` in `dir`, trimmed; none when git fails or prints nothing.
#[must_use]
pub fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output_logged()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// A recap built from the store and the worktree, with `reason` as its first line.
///
/// # Errors
///
/// Fails when the task's folder cannot be worked out or the store fails.
pub fn mechanical(store: &Store, env: &Env<'_>, task: &Task, reason: &str) -> Result<String> {
    let dir = env.task_dir(task)?;
    let mut text = format!("# Recap of {} ({reason})\n\n", task.name);
    let _ = writeln!(
        text,
        "- state: {}",
        task.state_before_park.unwrap_or(task.state)
    );
    let _ = writeln!(
        text,
        "- model: {}, {}, mode: {}",
        task.model,
        task.effort_label(),
        task.permission_mode
    );
    let _ = writeln!(text, "- brief: {}", task.brief_path);
    let _ = writeln!(text, "- folder: {}", super::slashed(&dir));
    if dir.is_dir() {
        if let Some(branch) = headwork_adapters::gitfiles::dirs(&dir)
            .and_then(|dirs| dirs.abbrev_head())
            .or_else(|| git_text(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]))
        {
            let _ = writeln!(text, "- branch: {branch}");
        }
        if let Some(head) = git_text(&dir, &["log", "-1", "--format=%h %s"]) {
            let _ = writeln!(text, "- head: {head}");
        }
        match git_text(&dir, &["status", "--short"]) {
            Some(status) => {
                let lines: Vec<&str> = status.lines().collect();
                let _ = writeln!(text, "- uncommitted files: {}", lines.len());
                for line in lines.iter().take(FILE_LIMIT) {
                    let _ = writeln!(text, "  - `{}`", line.trim());
                }
                if lines.len() > FILE_LIMIT {
                    let _ = writeln!(text, "  - and {} more", lines.len() - FILE_LIMIT);
                }
            }
            None => text.push_str("- uncommitted files: none\n"),
        }
    }
    match &task.last_report {
        Some(report) => {
            let _ = writeln!(text, "- last report: {report}");
        }
        None => text.push_str("- last report: none\n"),
    }
    for (question, options) in store.waiting_questions(task.id)? {
        let _ = writeln!(
            text,
            "- open question to the user: {question} (options: {options})"
        );
    }
    for (question, answer) in store.answered_questions(task.id, ANSWERED_LIMIT)? {
        let _ = writeln!(
            text,
            "- the user already decided, do not ask again: {} -> {}",
            cut(&question),
            cut(&answer)
        );
    }
    for pr in store.recorded_prs(task.id)? {
        let _ = writeln!(text, "- pull request {} ({})", pr.url, pr.state);
    }
    for part in store.parts(task.id)? {
        let part = store.task(part)?;
        let _ = writeln!(text, "- part {} ({})", part.name, part.state);
    }
    for job in store.open_jobs(Some(task.id))? {
        let _ = writeln!(text, "{}", job_line(&job));
    }
    let events = store.events_without(
        EventFilter {
            task: Some(task.id),
            limit: EVENT_LIMIT,
        },
        &NOISY_EVENTS,
    )?;
    let lines = event_lines(&events);
    if !lines.is_empty() {
        text.push_str("- recent log of this task, oldest first:\n");
        text.push_str(&lines);
    }
    text.push_str(
        "- this is a mechanical recap: the session wrote none of its own, so its decisions and reasons are not here; \
         read the brief, the branch's commits and its pull requests, and ask the user when something is unclear\n",
    );
    Ok(text)
}

/// The recap's line for an open job; one stopped on purpose says how it starts again and that only the user's go does.
fn job_line(job: &JobRow) -> String {
    let checkpoint = job
        .checkpoint_path
        .as_deref()
        .map_or_else(String::new, |path| format!(", checkpoint {path}"));
    let command = job.argv.join(" ");
    if job.park_cause == Some(ParkCause::Stopped) {
        return format!(
            "- job `{}` ({}, id {id}, {}): `{command}` in {}{checkpoint}; a resume does not restart it; do not start it \
             without the user's go, then use `job_start` with `id` {id}",
            job.label,
            job.park_policy,
            super::jobs::STOPPED_ON_PURPOSE,
            job.cwd,
            id = job.id
        );
    }
    format!(
        "- job `{}` ({}, {}, restart {}): `{command}` in {}{checkpoint}",
        job.label,
        job.park_policy,
        job.state,
        if job.restart { "yes" } else { "no" },
        job.cwd
    )
}

/// Records a mechanical recap of a task. A failure is logged as an event and never stops the caller.
pub fn note(store: &mut Store, env: &Env<'_>, task: &Task, kind: RecapKind, reason: &str) {
    note_asking(store, env, task, kind, reason, &[]);
}

/// Like [`note`], with a line per question the task should ask again after the resume, as a park writes them.
pub fn note_asking(
    store: &mut Store,
    env: &Env<'_>,
    task: &Task,
    kind: RecapKind,
    reason: &str,
    asked: &[(String, String)],
) {
    let session = store.session_of(task.id).ok().flatten().map(|s| s.id);
    let result = mechanical(store, env, task, reason).and_then(|mut body| {
        for (question, options) in asked {
            let _ = std::fmt::Write::write_fmt(
                &mut body,
                format_args!(
                    "- ask this again after the resume: {question} (options: {options})\n"
                ),
            );
        }
        store
            .add_recap(
                &NewRecap {
                    task_id: Some(task.id),
                    session_id: session.as_deref(),
                    kind,
                    body: &body,
                },
                Actor::Tick,
            )
            .map_err(Into::into)
    });
    if let Err(error) = result {
        let data = serde_json::json!({ "error": format!("{error:#}") });
        drop(store.append_event(
            env.actor,
            Some(task.id),
            session.as_deref(),
            "recap-error",
            &data,
        ));
    }
}

/// Writes `handoffs/<name>.md`: the session's own recap when it wrote one, then the facts the tool recorded.
///
/// # Errors
///
/// Fails when the folder or file cannot be written.
pub fn write_handoff(
    env: &Env<'_>,
    task: &Task,
    session_recap: Option<&str>,
    facts: &str,
) -> Result<std::path::PathBuf> {
    let path = env.home.handoff_path(&task.name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut text = String::new();
    if let Some(recap) = session_recap {
        text.push_str("# Your own recap\n\n");
        text.push_str(recap.trim_end());
        text.push_str("\n\n");
    }
    text.push_str(facts.trim_end());
    text.push('\n');
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}
