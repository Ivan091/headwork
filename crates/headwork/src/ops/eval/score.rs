//! The score of a finished run: the hidden test on a fresh clone, the figures of `headwork numbers`, the restarts and the
//! hygiene of what is left behind.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result};
use headwork_adapters::forge::{Forge, git_command, strip_git_variables};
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
        set(figure, total(&numbers, key)?);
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

/// The sum of `key` over every project and week of `numbers --json`; a week or a project without it is an error.
fn total(numbers: &Value, key: &str) -> Result<f64> {
    let mut sum = 0.0;
    for week in array(numbers, "weeks")? {
        for project in array(week, "projects")? {
            sum += project[key]
                .as_f64()
                .with_context(|| format!("`numbers --json` has a project without `{key}`"))?;
        }
    }
    Ok(sum)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    value[key]
        .as_array()
        .with_context(|| format!("the JSON has no list `{key}`: {value}"))
}

/// A fresh clone of the origin with `hidden/` copied over it, where `check` runs.
fn hidden_test(case: &Case, home: &Path) -> Result<(bool, String)> {
    let origin = Forge::of_home(home).repo(PROJECT)?.origin();
    let score = home.join("score");
    std::fs::create_dir_all(&score).with_context(|| format!("creating {}", score.display()))?;
    let clone = score.join("clone");
    let ran = timed::run(
        git_command(&score)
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
    strip_git_variables(&mut command);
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

/// What the hygiene checks judge.
#[derive(Debug, Default)]
struct Left {
    /// The folders of the home's `projects`.
    folders: Vec<String>,
    /// `git worktree list --porcelain` of the project.
    worktrees: String,
    /// `reap --dry-run --just-ended --json`.
    reaped: Value,
    /// The recorded processes that still run.
    recorded: Vec<u32>,
    /// The panes that run.
    panes: Vec<String>,
}

/// The five hygiene checks over what is left and the item's `backlog show --json`.
fn judge(left: &Left, item: &Value) -> Result<Vec<Hygiene>> {
    let present = |key: &str| {
        let missing = item[key].as_array().is_none_or(Vec::is_empty);
        missing.then(|| format!("the item holds no {key}"))
    };
    Ok(vec![
        check(
            "worktree",
            &worktree_problems(left),
            "only the main checkout",
        ),
        check("processes", &process_problems(left)?, "none left"),
        check("host", &left.panes, "no pane runs"),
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

fn worktree_problems(left: &Left) -> Vec<String> {
    let folders = left
        .folders
        .iter()
        .filter(|name| *name != PROJECT)
        .map(|name| format!("the folder {name} is left"));
    let listed = left
        .worktrees
        .lines()
        .filter(|line| line.starts_with("worktree "))
        .skip(1)
        .map(|line| format!("git lists {line}"));
    folders.chain(listed).collect()
}

/// What `reap` would end, the leftovers of the home's sessions it may not end, and the recorded processes that run.
/// The protected and the orphaned shells of the machine it spares are not this home's leftovers.
fn process_problems(left: &Left) -> Result<Vec<String>> {
    let beyond = array(&left.reaped, "spared")?.iter().filter(|spared| {
        spared["why"]["kind"] == "out_of_reach" && spared["why"]["session"].is_string()
    });
    let mut problems: Vec<String> = array(&left.reaped, "ended")?
        .iter()
        .chain(beyond)
        .map(|found| format!("left over: {} (pid {})", found["image"], found["pid"]))
        .collect();
    problems.extend(
        left.recorded
            .iter()
            .map(|pid| format!("recorded process {pid} still runs")),
    );
    Ok(problems)
}

fn hygiene(headwork: &Harness, home: &Path, item: &Value) -> Result<Vec<Hygiene>> {
    let projects = home.join(PROJECTS_DIR);
    let reading = || format!("reading {}", projects.display());
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(&projects).with_context(reading)? {
        let name = entry.with_context(reading)?.file_name();
        folders.push(name.to_string_lossy().into_owned());
    }
    let listed = timed::run(
        git_command(&projects.join(PROJECT)).args(["worktree", "list", "--porcelain"]),
        Duration::from_secs(60),
    )
    .context("listing the worktrees")?;
    anyhow::ensure!(listed.success(), "git worktree list: {}", listed.printed());
    let mut recorded = Vec::new();
    for own in Store::recorded_processes_at(&home.join("state.db"))? {
        let same = |now: &ProcessIdentity| now.started.abs_diff(own.started) <= START_SLACK_S;
        if proc::identify(own.pid).as_ref().is_some_and(same) {
            recorded.push(own.pid);
        }
    }
    let left = Left {
        folders,
        worktrees: listed.stdout,
        reaped: headwork.json(&["reap", "--dry-run", "--just-ended", "--json"])?,
        recorded,
        panes: running_panes(home)?,
    };
    judge(&left, item)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a failed fixture fails the test")]
mod tests {
    use serde_json::json;

    use super::*;

    type Spoil = (&'static str, fn(&mut Left));

    fn clean() -> Left {
        Left {
            folders: vec![PROJECT.to_owned()],
            worktrees: "worktree /main\nHEAD 1\n".to_owned(),
            reaped: json!({ "ended": [], "spared": [] }),
            ..Left::default()
        }
    }

    fn failed(left: &Left, item: &Value) -> Vec<String> {
        judge(left, item)
            .unwrap()
            .into_iter()
            .filter(|check| !check.ok)
            .map(|check| check.name)
            .collect()
    }

    fn whole() -> Value {
        json!({ "recaps": [1], "reports": [1] })
    }

    #[test]
    fn each_hygiene_check_fails_on_what_it_looks_for() {
        assert!(failed(&clean(), &whole()).is_empty(), "all fine");
        let verdict = |why: Value| json!({ "pid": 7, "image": "sleep", "why": why });
        let spared = |why: Value| json!({ "ended": [], "spared": [verdict(why)] });
        let cases: [Spoil; 3] = [
            ("worktree", |left| left.folders.push("app-task".to_owned())),
            ("worktree", |left| {
                left.worktrees.push_str("\nworktree /other\n");
            }),
            ("host", |left| left.panes.push("app (pid 1)".to_owned())),
        ];
        for (name, spoil) in cases {
            let mut left = clean();
            spoil(&mut left);
            assert_eq!(failed(&left, &whole()), [name], "{left:?}");
        }
        let ended =
            json!({ "ended": [verdict(json!({ "kind": "session", "name": "a" }))], "spared": [] });
        let beyond = spared(json!({ "kind": "out_of_reach", "session": "a" }));
        for reaped in [ended, beyond] {
            let left = Left { reaped, ..clean() };
            assert_eq!(failed(&left, &whole()), ["processes"], "{left:?}");
        }
        for why in [
            json!({ "kind": "out_of_reach", "session": null }),
            json!({ "kind": "protected", "session": "a" }),
            json!({ "kind": "busy" }),
        ] {
            let left = Left {
                reaped: spared(why),
                ..clean()
            };
            assert!(failed(&left, &whole()).is_empty(), "{left:?}");
        }
        let left = Left {
            recorded: vec![7],
            ..clean()
        };
        assert_eq!(failed(&left, &whole()), ["processes"], "recorded");
        assert_eq!(
            failed(&clean(), &json!({ "recaps": [], "reports": [1] })),
            ["recap"],
            "recap"
        );
        assert_eq!(
            failed(&clean(), &json!({ "recaps": [1] })),
            ["report"],
            "report"
        );
    }

    #[test]
    fn a_missing_week_list_or_figure_is_an_error_and_no_zero() {
        let numbers = json!({ "weeks": [{ "projects": [] }, { "projects": [{ "asks": 2 }, { "asks": 1 }] }] });
        assert_eq!(total(&numbers, "asks").unwrap(), 3.0, "summed");
        assert!(total(&numbers, "touches").is_err(), "no figure");
        assert!(total(&json!({}), "asks").is_err(), "no weeks");
        assert!(
            total(&json!({ "weeks": [{}] }), "asks").is_err(),
            "no projects"
        );
    }
}
