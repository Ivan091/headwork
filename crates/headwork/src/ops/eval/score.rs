//! The score of a finished run: the hidden test on a fresh clone, the figures of `headwork numbers`, the restarts and the
//! hygiene of what is left behind.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result};
use headwork_adapters::forge::Forge;
use headwork_adapters::proc::{self, ProcessIdentity};
use headwork_adapters::runtime::{ENV_HOME, ENV_ROLE, ENV_SESSION};
use headwork_adapters::timed;
use headwork_core::eval::{Figure, Figures};
use headwork_core::process::START_SLACK_S;
use headwork_store::Store;
use serde_json::Value;

use super::PROJECTS_DIR;
use super::case::Case;
use super::harness::Harness;
use super::report::{Hygiene, RunResult};
use super::run::{PROJECT, copy_tree, running_panes};

/// What the run left when it ended.
#[derive(Debug)]
pub(super) struct Ended {
    /// `backlog show --json` of the item.
    pub(super) item: Value,
    /// How the run ended.
    pub(super) status: String,
    pub(super) marks: Vec<String>,
    pub(super) models: Vec<String>,
    pub(super) wall: Duration,
}

/// Scores the run.
pub(super) fn score(
    headwork: &Harness,
    case: &Case,
    home: &Path,
    ended: Ended,
) -> Result<RunResult> {
    let (hidden_passed, hidden_detail) = hidden_test(case, home)?;
    let numbers = headwork.json(&["numbers", "--json"])?;
    let restarts = restarts(headwork, &ended.item)?;
    let hygiene = hygiene(headwork, home, &ended.item)?;
    let failures = hygiene.iter().filter(|check| !check.ok).count();
    let mut figures = Figures::new();
    let mut set = |figure, value: f64| {
        figures.insert(figure, value);
    };
    set(Figure::HiddenPassed, if hidden_passed { 1.0 } else { 0.0 });
    set(Figure::Marks, count(ended.marks.len()));
    for (figure, key) in [
        (Figure::Merged, "merged"),
        (Figure::Untouched, "untouched"),
        (Figure::Touches, "touches"),
        (Figure::Asks, "asks"),
        (Figure::QuietGaps, "quiet_gaps"),
        (Figure::QuietHours, "quiet_hours"),
        (Figure::LostTasks, "lost_tasks"),
        (Figure::LostSessions, "lost_sessions"),
        (Figure::CostMicros, "micros"),
    ] {
        set(figure, total(&numbers, key));
    }
    set(Figure::Restarts, count(restarts));
    set(Figure::HygieneFailures, count(failures));
    set(
        Figure::WallS,
        (ended.wall.as_secs_f64() * 10.0).round() / 10.0,
    );
    let mut result = RunResult {
        case: case.name.clone(),
        run: 0,
        ended: ended.status,
        passed: false,
        hidden_passed,
        hidden_detail,
        figures,
        marks: ended.marks,
        hygiene,
        models: ended.models,
        numbers,
        error: None,
        home: String::new(),
    };
    result.settle_passed();
    Ok(result)
}

fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The sum of `key` over every project and week of `numbers --json`.
fn total(numbers: &Value, key: &str) -> f64 {
    numbers["weeks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|week| week["projects"].as_array().into_iter().flatten())
        .filter_map(|project| project[key].as_f64())
        .sum()
}

/// A fresh clone of the origin with `hidden/` copied over it, where `check` runs.
fn hidden_test(case: &Case, home: &Path) -> Result<(bool, String)> {
    let origin = Forge::of_home(home).repo(PROJECT)?.origin();
    let score = home.join("score");
    std::fs::create_dir_all(&score).with_context(|| format!("creating {}", score.display()))?;
    let clone = score.join("clone");
    let ran = timed::run(
        Command::new("git")
            .args(["clone", "--quiet"])
            .arg(&origin)
            .arg(&clone),
        Duration::from_secs(case.spec.timeout_s),
    )
    .context("cloning the origin for the hidden test")?;
    anyhow::ensure!(ran.success(), "cloning the origin: {}", ran.printed());
    copy_tree(&case.dir.join("hidden"), &clone)?;
    let (program, args) = case
        .spec
        .check
        .split_first()
        .context("`check` names no command")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&clone)
        .env_remove(ENV_SESSION)
        .env_remove(ENV_ROLE)
        .env_remove(ENV_HOME);
    Ok(
        match timed::run(&mut command, Duration::from_secs(case.spec.timeout_s)) {
            Ok(ran) => (ran.success(), format!("{}: {}", ran.status, ran.printed())),
            Err(error) => (false, error.to_string()),
        },
    )
}

/// The sessions the item's tasks had, after the first.
fn restarts(headwork: &Harness, item: &Value) -> Result<usize> {
    let mut sessions = BTreeSet::new();
    for task in item["tasks"].as_array().into_iter().flatten() {
        let Some(name) = task["name"].as_str() else {
            continue;
        };
        let events = headwork.json(&["log", name, "--json", "--limit", "100000"])?;
        sessions.extend(
            events
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|event| event["session_id"].as_str().map(str::to_owned)),
        );
    }
    Ok(sessions.len().saturating_sub(1))
}

fn check(name: &str, problems: &[String], fine: &str) -> Hygiene {
    Hygiene {
        name: name.to_owned(),
        ok: problems.is_empty(),
        detail: if problems.is_empty() {
            fine.to_owned()
        } else {
            problems.join("; ")
        },
    }
}

fn hygiene(headwork: &Harness, home: &Path, item: &Value) -> Result<Vec<Hygiene>> {
    let present = |key: &str| {
        let missing = item[key].as_array().is_none_or(Vec::is_empty);
        missing.then(|| format!("the item holds no {key}"))
    };
    Ok(vec![
        check("worktree", &worktrees(home)?, "only the main checkout"),
        check("processes", &processes(headwork, home)?, "none left"),
        check("host", &running_panes(home)?, "no pane runs"),
        check(
            "recap",
            &present("recaps").into_iter().collect::<Vec<_>>(),
            "present",
        ),
        check(
            "report",
            &present("reports").into_iter().collect::<Vec<_>>(),
            "present",
        ),
    ])
}

fn worktrees(home: &Path) -> Result<Vec<String>> {
    let projects = home.join(PROJECTS_DIR);
    let mut problems = Vec::new();
    for entry in
        std::fs::read_dir(&projects).with_context(|| format!("reading {}", projects.display()))?
    {
        let name = entry
            .with_context(|| format!("reading {}", projects.display()))?
            .file_name();
        if name != PROJECT {
            problems.push(format!("the folder {} is left", name.to_string_lossy()));
        }
    }
    let ran = timed::run(
        Command::new("git")
            .arg("-C")
            .arg(projects.join(PROJECT))
            .args(["worktree", "list", "--porcelain"]),
        Duration::from_secs(60),
    )
    .context("listing the worktrees")?;
    anyhow::ensure!(ran.success(), "git worktree list: {}", ran.printed());
    for line in ran
        .stdout
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .skip(1)
    {
        problems.push(format!("git lists {line}"));
    }
    Ok(problems)
}

fn processes(headwork: &Harness, home: &Path) -> Result<Vec<String>> {
    let reaped = headwork.json(&["reap", "--dry-run", "--json"])?;
    let mut problems: Vec<String> = reaped["ended"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|left| format!("left over: {} (pid {})", left["image"], left["pid"]))
        .collect();
    for own in Store::recorded_processes_at(&home.join("state.db"))? {
        let same = |now: &ProcessIdentity| now.started.abs_diff(own.started) <= START_SLACK_S;
        if proc::identify(own.pid).as_ref().is_some_and(same) {
            problems.push(format!("recorded process {} still runs", own.pid));
        }
    }
    Ok(problems)
}
