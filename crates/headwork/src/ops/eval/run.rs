//! One run of one case: a fresh eval home with its forge and project, the ticket started, the tick and the scripted user
//! until the item settles, then the score.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use headwork_adapters::forge::Forge;
use headwork_adapters::host::TerminalHost as _;
use headwork_adapters::host::process::ProcessHost;
use headwork_adapters::timed;
use serde_json::Value;

use super::case::Case;
use super::harness::Harness;
use super::report::RunResult;
use super::user::{Delivery, ScriptedUser};
use super::{BIN_DIR, PROJECTS_DIR, end_recorded, score};
use crate::home::Home;

/// The project the case's repository becomes.
pub(super) const PROJECT: &str = "app";

/// The folder of an eval home the answers the fake claude reads are dropped in.
const ANSWERS_DIR: &str = "answers";

/// How often the run looks.
const POLL: Duration = Duration::from_secs(1);

/// How long after the end the tick goes on until the panes are gone and the tasks closed.
const SETTLE: Duration = Duration::from_secs(30);

const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// The identity the runner's commits and the sessions' commits in the case's repository carry.
const GIT_USER: &str = "headwork eval";
const GIT_EMAIL: &str = "eval@headwork.invalid";

/// What a run needs besides its case.
#[derive(Debug, Clone)]
pub(super) struct Setup {
    pub(super) harness: Harness,
    pub(super) checkout: PathBuf,
    pub(super) fake_claude: PathBuf,
}

/// Where the eval home of a case's `n`th run is.
fn home_of(checkout: &Path, name: &str) -> PathBuf {
    checkout
        .join("target")
        .join(headwork_core::sandbox::EVAL_DIR)
        .join(name)
}

/// Runs `case` for the `n`th time; an error becomes a failed result.
pub(super) fn run(setup: &Setup, case: &Case, n: u32) -> RunResult {
    let name = format!("eval-{}-{n}", case.name);
    let home = home_of(&setup.checkout, &name);
    let started = Instant::now();
    let outcome = play(setup, case, &name, &home, started);
    let ended = Home::at(Some(home.clone())).and_then(|home| end_recorded(&home));
    let mut result = outcome.unwrap_or_else(|error| {
        RunResult::failed(&case.name, n, &format!("{error:#}"), started.elapsed())
    });
    result.run = n;
    result.home = super::super::slashed(&home);
    if let Err(error) = ended {
        result.error.get_or_insert_with(|| format!("{error:#}"));
        result.settle_passed();
    }
    result
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let ran = timed::run(
        Command::new("git").arg("-C").arg(dir).args(args),
        GIT_TIMEOUT,
    )
    .with_context(|| format!("running git {}", args.join(" ")))?;
    if !ran.success() {
        bail!(
            "git {} in {}: {}",
            args.join(" "),
            dir.display(),
            ran.printed()
        );
    }
    Ok(ran.stdout)
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// Copies the tree at `from` over `to`.
pub(super) fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let copying = || format!("copying {} to {}", from.display(), to.display());
    std::fs::create_dir_all(to).with_context(copying)?;
    for entry in std::fs::read_dir(from).with_context(copying)? {
        let entry = entry.with_context(copying)?;
        let target = to.join(entry.file_name());
        if entry.file_type().with_context(copying)?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).with_context(copying)?;
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("creating {}", folder.display()))?;
    }
    std::fs::copy(from, to)
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// The forge's repository, its clone as the project, seeded and pushed.
fn seed(case: &Case, home: &Path) -> Result<PathBuf> {
    let gh = home.join(BIN_DIR).join(executable("gh"));
    let repo = Forge::of_home(home).create(PROJECT, &case.spec.ci, &gh)?;
    let projects = home.join(PROJECTS_DIR);
    let origin = super::super::slashed(&repo.origin());
    git(&projects, &["clone", "--quiet", &origin, PROJECT])?;
    let main = projects.join(PROJECT);
    for (key, value) in [
        ("user.name", GIT_USER),
        ("user.email", GIT_EMAIL),
        ("commit.gpgsign", "false"),
    ] {
        git(&main, &["config", key, value])?;
    }
    git(&main, &["checkout", "--quiet", "-B", "master"])?;
    let files = case.dir.join("seed");
    if files.is_dir() {
        copy_tree(&files, &main)?;
    }
    git(&main, &["add", "--all"])?;
    git(&main, &["commit", "--quiet", "--allow-empty", "-m", "seed"])?;
    git(&main, &["push", "--quiet", "origin", "master"])?;
    Ok(main)
}

/// Makes the home ready and starts the case's item; its id.
fn start(setup: &Setup, case: &Case, name: &str, home: &Path) -> Result<i64> {
    setup.harness.run(&["eval", "init", name, "--force"])?;
    copy(
        &setup.fake_claude,
        &home.join(BIN_DIR).join(executable("claude")),
    )?;
    copy(
        &case.dir.join("script.toml"),
        &home.join("scripts/default.toml"),
    )?;
    let main = seed(case, home)?;
    write(
        &home.join("config.toml"),
        &format!(
            "[machine]\nhost = \"process\"\n\n[project.{PROJECT}]\nmain = \"{}\"\nallowed_repos = [\"eval/{PROJECT}\"]\n",
            super::super::slashed(&main)
        ),
    )?;
    let brief = home.join("ticket.md");
    copy(&case.dir.join("ticket.md"), &brief)?;
    let headwork = setup.harness.over(home);
    headwork.run(&[
        "backlog",
        "add",
        "--title",
        &case.ticket.title,
        "--brief-file",
        &brief.display().to_string(),
        "--",
        PROJECT,
        &case.ticket.text,
    ])?;
    let items = headwork.json(&["backlog", "list", "--json", "--status", "all"])?;
    let id = items[0]["id"]
        .as_i64()
        .with_context(|| format!("the added item is not listed: {items}"))?;
    let level = case.spec.review.to_string();
    headwork.run(&["backlog", "edit", &id.to_string(), "--review", &level])?;
    headwork.run(&["backlog", "start", &id.to_string(), "--now"])?;
    Ok(id)
}

/// Hands an answer over: with `answer`, else, for the dialog of a session, through the file the fake claude reads.
fn deliver(headwork: &Harness, home: &Path, delivery: &Delivery) -> Result<()> {
    let ask = delivery.ask.to_string();
    if headwork
        .ran(&["answer", "--", &ask, &delivery.answer])?
        .success()
    {
        return Ok(());
    }
    let Some(session) = &delivery.session else {
        return Ok(());
    };
    let folder = home.join(ANSWERS_DIR);
    std::fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    let part = folder.join(format!(".{session}.part"));
    write(&part, &delivery.answer)?;
    std::fs::rename(&part, folder.join(session))
        .with_context(|| format!("handing over the answer to ask {ask}"))
}

/// Whether a program of a pane of the home's process host runs.
pub(super) fn running_panes(home: &Path) -> Result<Vec<String>> {
    let host = ProcessHost::new(home.join("host/process"), Box::new(|_| Ok(())));
    Ok(host
        .panes()
        .context("reading the panes")?
        .into_iter()
        .filter(|pane| pane.running)
        .map(|pane| format!("{} (pid {})", pane.label, pane.pid.unwrap_or_default()))
        .collect())
}

fn item(headwork: &Harness, id: i64) -> Result<Value> {
    headwork.json(&["backlog", "show", &id.to_string(), "--json"])
}

fn board(headwork: &Harness) -> Result<Value> {
    headwork.json(&["board", "--all", "--json"])
}

fn asks_wait(board: &Value) -> bool {
    let tasks = board["tasks"].as_array().into_iter().flatten();
    tasks
        .map(|task| &task["asks"])
        .chain([&board["other_asks"]])
        .any(|asks| asks.as_array().is_some_and(|asks| !asks.is_empty()))
}

fn models_of(board: &Value, into: &mut Vec<String>) {
    for task in board["tasks"].as_array().into_iter().flatten() {
        if let Some(model) = task["model"].as_str()
            && !into.iter().any(|own| own == model)
        {
            into.push(model.to_owned());
        }
    }
}

/// Ticks and answers until the item is done, cancelled, blocked for good or out of time; says which.
fn drive(
    headwork: &Harness,
    home: &Path,
    case: &Case,
    id: i64,
    user: &mut ScriptedUser<'_>,
    models: &mut Vec<String>,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(case.spec.timeout_s);
    loop {
        headwork.ran(&["tick", "--json"])?;
        let seen = board(headwork)?;
        models_of(&seen, models);
        for delivery in user.turn(&seen, Instant::now()) {
            deliver(headwork, home, &delivery)?;
        }
        let status = item(headwork, id)?["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if status == "done" || status == "cancelled" {
            return Ok(status);
        }
        if status == "blocked" && !asks_wait(&seen) && running_panes(home)?.is_empty() {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Ok("timeout".to_owned());
        }
        std::thread::sleep(POLL);
    }
}

/// Ticks a while longer, so hygiene is judged after the close.
fn settle(headwork: &Harness, home: &Path, id: i64) -> Result<()> {
    let deadline = Instant::now() + SETTLE;
    loop {
        let shown = item(headwork, id)?;
        let closed = shown["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|task| task["state"] == "closed");
        if (closed && running_panes(home)?.is_empty()) || Instant::now() >= deadline {
            return Ok(());
        }
        headwork.ran(&["tick", "--json"])?;
        std::thread::sleep(POLL);
    }
}

fn play(
    setup: &Setup,
    case: &Case,
    name: &str,
    home: &Path,
    started: Instant,
) -> Result<RunResult> {
    let id = start(setup, case, name, home)?;
    let headwork = setup.harness.over(home);
    let mut user = ScriptedUser::new(&case.sheet, Duration::from_secs(case.spec.ask_timeout_s));
    let mut models = Vec::new();
    let ended = drive(&headwork, home, case, id, &mut user, &mut models)?;
    settle(&headwork, home, id)?;
    let wall = started.elapsed();
    models_of(&board(&headwork)?, &mut models);
    models.sort();
    score::score(
        &headwork,
        case,
        home,
        score::Ended {
            item: item(&headwork, id)?,
            status: ended,
            marks: user.marks(),
            models,
            wall,
        },
    )
}
