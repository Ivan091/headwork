//! `headwork eval`: behavioural evals of the injected rules (`docs/evals.md`).
//!
//! A scenario starts one headless `claude` session against a throwaway home, plays the user's side of the dialog from a
//! script, and grades the end state: the store's events and the session's own tool calls.

pub mod grade;
pub mod protocol;
pub mod run;
pub mod scenario;

use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use self::run::{ConfigPaths, RunOptions, RunResult};
use self::scenario::{Loaded, Scenario};

/// Where the scenarios live in the repository.
pub const SCENARIOS_DIR: &str = "evals/scenarios";

/// The headwork repository: the nearest folder above `start` (or `start` itself) that holds the rules and the plugin.
///
/// # Errors
///
/// Fails when no folder on the way up holds `rules/worker.md` and `plugin/hooks/hooks.json`.
pub fn find_repo(start: &Path) -> Result<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("rules/worker.md").is_file() && dir.join("plugin/hooks/hooks.json").is_file())
        .map(Path::to_path_buf)
        .with_context(|| {
            format!(
                "no headwork repository above {}: pass --repo DIR, the folder with rules/worker.md and plugin/hooks/hooks.json",
                start.display()
            )
        })
}

/// The folder of the scenarios: `--dir`, else the repository's.
///
/// # Errors
///
/// Fails when neither `--dir` nor a repository is known.
pub fn scenarios_dir(dir: Option<PathBuf>, repo: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = dir {
        return Ok(dir);
    }
    let repo = match repo {
        Some(repo) => repo.to_path_buf(),
        None => find_repo(&std::env::current_dir().context("the current folder is unknown")?)?,
    };
    Ok(repo.join(SCENARIOS_DIR))
}

#[derive(Serialize)]
struct Listed<'a> {
    name: &'a str,
    role: &'a str,
    summary: &'a str,
}

/// Prints the scenarios.
///
/// # Errors
///
/// Fails when the folder cannot be read or the output cannot be written.
pub fn list(dir: &Path, json: bool, out: &mut impl Write) -> Result<bool> {
    let loaded = scenario::load_dir(dir)?;
    if json {
        let rows: Vec<Listed<'_>> = loaded
            .scenarios
            .iter()
            .map(|scenario| Listed {
                name: &scenario.name,
                role: scenario.role.as_str(),
                summary: &scenario.summary,
            })
            .collect();
        serde_json::to_writer_pretty(&mut *out, &rows)?;
        writeln!(out)?;
    } else {
        let width = loaded
            .scenarios
            .iter()
            .map(|scenario| scenario.name.len())
            .max()
            .unwrap_or(0);
        for scenario in &loaded.scenarios {
            writeln!(
                out,
                "{:<width$}  {:<6}  {}",
                scenario.name,
                scenario.role.as_str(),
                scenario.summary
            )?;
        }
    }
    Ok(loaded.problems.is_empty())
}

#[derive(Serialize)]
struct Checked<'a> {
    scenarios: usize,
    problems: &'a [scenario::Problem],
}

fn config_problems(loaded: &Loaded) -> Vec<scenario::Problem> {
    let paths = ConfigPaths {
        repo: PathBuf::from("/eval/repo"),
        main: PathBuf::from("/eval/run/repo"),
    };
    loaded
        .scenarios
        .iter()
        .filter_map(|scenario| {
            let parsed = run::config_text(scenario, &paths)
                .and_then(|text| headwork_core::Config::parse(&text, "eval").map_err(Into::into));
            parsed.err().map(|error| scenario::Problem {
                file: format!("{}.toml", scenario.name),
                message: format!("the [config] table does not make a valid config: {error:#}"),
            })
        })
        .collect()
}

/// Validates every scenario of a folder, the generated config of each included, and prints what it found.
///
/// # Errors
///
/// Fails when the folder cannot be read or the output cannot be written.
pub fn check(dir: &Path, json: bool, out: &mut impl Write) -> Result<bool> {
    let mut loaded = scenario::load_dir(dir)?;
    let extra = config_problems(&loaded);
    loaded.problems.extend(extra);
    if json {
        let report = Checked {
            scenarios: loaded.scenarios.len(),
            problems: &loaded.problems,
        };
        serde_json::to_writer_pretty(&mut *out, &report)?;
        writeln!(out)?;
    } else {
        for problem in &loaded.problems {
            writeln!(out, "problem  {}: {}", problem.file, problem.message)?;
        }
        writeln!(
            out,
            "{} scenarios, {} problems",
            loaded.scenarios.len(),
            loaded.problems.len()
        )?;
    }
    Ok(loaded.problems.is_empty())
}

/// What `run` takes besides the scenario names.
#[derive(Debug, Clone)]
pub struct RunArgs {
    /// The scenarios' folder.
    pub dir: PathBuf,
    /// The names to run, in order; every scenario when empty.
    pub names: Vec<String>,
    /// The headwork repository.
    pub repo: PathBuf,
    /// The session's model.
    pub model: String,
    /// The `claude` program.
    pub claude: String,
    /// The budget of one session.
    pub budget_usd: f64,
    /// Keep every run folder.
    pub keep: bool,
    /// Print JSON.
    pub json: bool,
    /// The folder that holds the run folders.
    pub out_dir: Option<PathBuf>,
    /// The `headwork` program the sessions call.
    pub exe: PathBuf,
}

#[derive(Serialize)]
struct Failed<'a> {
    scenario: &'a str,
    error: String,
}

/// The line a result takes in the text output, then one line per failed check.
#[must_use]
pub fn render_result(result: &RunResult) -> String {
    let mut text = format!(
        "{}  {}  turns {}  ${:.2}",
        if result.passed { "pass" } else { "fail" },
        result.scenario,
        result.turns,
        result.cost_usd
    );
    if result.timed_out {
        text.push_str("  (timed out)");
    }
    text.push('\n');
    for check in result.failed() {
        let _ = writeln!(text, "    - {}: {}", check.label, check.reason);
    }
    text
}

/// Runs scenarios one after the other and prints the results; the exit code is 0 when all passed, 1 when one failed and
/// 2 when one could not run.
///
/// # Errors
///
/// Fails when the scenarios cannot be read, a name is unknown, or the output cannot be written.
pub fn run_all(args: &RunArgs, out: &mut impl Write) -> Result<u8> {
    let loaded = scenario::load_dir(&args.dir)?;
    if !loaded.problems.is_empty() {
        bail!("the scenarios have problems; run `headwork eval check`");
    }
    let chosen: Vec<&Scenario> = if args.names.is_empty() {
        loaded.scenarios.iter().collect()
    } else {
        args.names
            .iter()
            .map(|name| {
                loaded
                    .scenarios
                    .iter()
                    .find(|scenario| &scenario.name == name)
                    .with_context(|| format!("no scenario `{name}`"))
            })
            .collect::<Result<_>>()?
    };
    let root = args.out_dir.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("headwork-eval-{}", uuid::Uuid::new_v4()))
    });
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    let opts = RunOptions {
        repo: args.repo.clone(),
        claude: args.claude.clone(),
        model: args.model.clone(),
        budget_usd: args.budget_usd,
        exe: args.exe.clone(),
    };
    if !args.json {
        writeln!(out, "runs in {}", root.display())?;
    }
    let (mut passed, mut failed, mut broken) = (0_usize, 0_usize, 0_usize);
    let mut results: Vec<serde_json::Value> = Vec::new();
    for (index, scenario) in chosen.iter().enumerate() {
        let dir = root.join(format!("{:02}-{}", index + 1, scenario.name));
        match run::run_scenario(scenario, &opts, &dir) {
            Ok(result) => {
                if result.passed {
                    passed += 1;
                } else {
                    failed += 1;
                }
                if args.json {
                    results.push(serde_json::to_value(&result)?);
                } else {
                    out.write_all(render_result(&result).as_bytes())?;
                }
                if !args.keep {
                    std::fs::remove_dir_all(&dir).ok();
                }
            }
            Err(error) => {
                broken += 1;
                if args.json {
                    results.push(serde_json::to_value(Failed {
                        scenario: &scenario.name,
                        error: format!("{error:#}"),
                    })?);
                } else {
                    writeln!(out, "error  {}  {error:#}", scenario.name)?;
                }
            }
        }
    }
    if args.json {
        serde_json::to_writer_pretty(&mut *out, &results)?;
        writeln!(out)?;
    } else {
        writeln!(
            out,
            "{passed} passed, {failed} failed, {broken} could not run"
        )?;
    }
    Ok(if broken > 0 { 2 } else { u8::from(failed > 0) })
}

/// Grades a kept run folder again, against the scenario of the same name in `dir`, so a changed check applies.
///
/// # Errors
///
/// Fails when the run folder lacks its files or no scenario of its name is found.
pub fn grade_again(run_dir: &Path, dir: &Path, json: bool, out: &mut impl Write) -> Result<bool> {
    let before = std::fs::read_to_string(run_dir.join("result.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let name = before
        .as_ref()
        .and_then(|result| result.get("scenario"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .with_context(|| {
            format!(
                "{} has no result.json naming its scenario",
                run_dir.display()
            )
        })?;
    let loaded = scenario::load_dir(dir)?;
    let scenario = loaded
        .scenarios
        .into_iter()
        .find(|scenario| scenario.name == name)
        .with_context(|| format!("no valid scenario `{name}` in {}", dir.display()))?;
    let result = run::regrade(&scenario, run_dir)?;
    if json {
        serde_json::to_writer_pretty(&mut *out, &result)?;
        writeln!(out)?;
    } else {
        out.write_all(render_result(&result).as_bytes())?;
    }
    Ok(result.passed)
}
